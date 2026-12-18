//! Dependency-aware DAG load-order & crash bisector (`fablex bisect`).
//!
//! Traditional binary search over a flat mod list breaks whenever disabling half the list orphans
//! a dependent mod (`FX-E102`). [`BisectSessionState`] operates directly on the solved dependency DAG:
//!
//! 1. Every candidate test set `T` is **ancestor-closed** (`m in T => required_deps(m) subset T`),
//!    guaranteeing zero synthetic missing-dependency failures during bisection. Required
//!    dependencies are `dependencies` plus the provider mod of every `requires_interfaces`
//!    entry (the solver disables a mod whose interface provider is missing, `FX-E110`).
//! 2. The first probe always runs the full mod set. If the fault does not reproduce with every
//!    mod enabled, no single mod is to blame and the session ends with `NoSingleCulprit` instead
//!    of naming a mod that was never part of a failing probe.
//! 3. In any finite acyclic mod graph with `|suspects| >= 2`, at least one non-trivial
//!    ancestor-closed split `good U prefix` with `1 <= |prefix| < |suspects|` is mathematically
//!    guaranteed to exist (even on a linear dependency chain `A <- B <- C <- D`), isolating any
//!    single-mod fault in `O(log N)` tests.
//! 4. Optional suspect weights (from crash reports, causal breadcrumbs, runtime strikes, and mod
//!    trust levels) rank prime suspects up front and bias splits so high-risk mods are tested first.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::manifest::{split_interface_name, ModTrustLevel};
use crate::solver::ResolvedMod;

/// Schema tag persisted in `_runtime/bisect_state.json`.
pub const BISECT_STATE_SCHEMA: &str = "fablex.bisect-state/1";

/// Verdict recorded for one bisection test iteration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BisectVerdict {
    /// The tested mod subset booted / ran cleanly without reproducing the fault.
    Good,
    /// The fault reproduced with the tested mod subset active.
    Bad,
}

impl BisectVerdict {
    /// Canonical lowercase label (`"good"` or `"bad"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::Bad => "bad",
        }
    }
}

/// One historical bisection probe recorded in [`BisectSessionState`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BisectHistoryEntry {
    /// 1-based step number.
    pub step: usize,
    /// Mods that were enabled during this probe (in load order).
    pub tested_mods: Vec<String>,
    /// Player or automated `--cmd` verdict for this probe.
    pub verdict: BisectVerdict,
    /// Suspect pool count remaining after applying `verdict`.
    pub remaining_suspects: usize,
}

/// Suspect ranking entry combining crash telemetry and trust-surface heuristics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BisectSuspectScore {
    /// Mod identifier.
    pub mod_id: String,
    /// Heuristic suspicion score (higher = likelier crash/fault source).
    pub score: u32,
    /// Mod trust level (`native`, `game_memory_access`, or `sandboxed`).
    pub trust_level: ModTrustLevel,
    /// Human-readable evidence reasons contributing to `score`.
    pub reasons: Vec<String>,
}

/// Persistent session state for `fablex bisect` (`_runtime/bisect_state.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BisectSessionState {
    /// Schema identifier (`"fablex.bisect-state/1"`).
    pub schema: String,
    /// Original active mods in solved topological load order when `bisect start` began.
    pub all_mods: Vec<String>,
    /// Direct required dependencies (`mod_id -> [dep_mod_ids]`) restricted to `all_mods`.
    pub dependencies: BTreeMap<String, Vec<String>>,
    /// Mods already proven `good` (always ancestor-closed).
    pub good_mods: BTreeSet<String>,
    /// Remaining candidate culprit mods (ordered identically to `all_mods`).
    pub suspect_mods: Vec<String>,
    /// Active ancestor-closed mod subset currently staged for testing (`None` once converged).
    pub current_test_mods: Option<Vec<String>>,
    /// Mods that were already disabled in `_config/disabled_mods.toml` prior to `bisect start`,
    /// restored verbatim by `fablex bisect reset`.
    pub original_disabled_mods: Vec<String>,
    /// Whether `_config/disabled_mods.toml` existed on disk before `bisect start`.
    pub had_disabled_mods_file: bool,
    /// Prior ranked suspect evidence captured at `bisect start`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ranked_suspects: Vec<BisectSuspectScore>,
    /// Chronological history of completed bisection probes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<BisectHistoryEntry>,
}

/// Current status of a [`BisectSessionState`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum BisectOutcome {
    /// More probes needed (`current_test_mods` is staged for the next run).
    InProgress {
        /// Mods enabled for the current test step.
        test_mods: Vec<String>,
        /// Mods disabled for the current test step (out of `all_mods`).
        disabled_for_step: Vec<String>,
        /// Remaining suspect pool.
        suspects: Vec<String>,
        /// Estimated ceiling of steps remaining (`ceil(log2(|suspects|))`).
        estimated_steps_left: usize,
    },
    /// Bisection converged on a single culprit mod!
    Isolated {
        /// The isolated culprit `mod_id`.
        culprit: String,
        /// Required dependency chain needed to load `culprit` (excluding `culprit` itself).
        required_ancestors: Vec<String>,
        /// Total probes executed.
        steps_taken: usize,
    },
    /// Every mod passed (`good` with all mods enabled, or zero suspects remained): the issue did
    /// not reproduce or requires a multi-mod interaction outside single-mod fault isolation.
    NoSingleCulprit {
        /// Explanation for the player/developer.
        detail: String,
        /// Total probes executed.
        steps_taken: usize,
    },
}

impl BisectSessionState {
    /// Initializes a new DAG-aware bisection session over `resolved_mods` (which must already be
    /// in valid topological load order, e.g. from `check_mods_dir`).
    pub fn start(
        resolved_mods: &[ResolvedMod],
        original_disabled_mods: Vec<String>,
        had_disabled_mods_file: bool,
        extra_evidence: &BTreeMap<String, (u32, Vec<String>)>,
    ) -> Self {
        let all_set: BTreeSet<&str> = resolved_mods.iter().map(|m| m.mod_id.as_str()).collect();
        let all_mods: Vec<String> = resolved_mods.iter().map(|m| m.mod_id.clone()).collect();

        let mut dependencies: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for m in resolved_mods {
            let mut deps: BTreeSet<String> = m
                .manifest
                .dependencies
                .keys()
                .filter(|d| all_set.contains(d.as_str()))
                .cloned()
                .collect();
            // An interface provider is a hard requirement too: without it the solver disables
            // the requiring mod (`FX-E110`), which would skew the probe's verdict.
            for full in m.manifest.requires_interfaces.keys() {
                if let Ok((provider, _)) = split_interface_name(full) {
                    if provider != m.mod_id && all_set.contains(provider) {
                        deps.insert(provider.to_owned());
                    }
                }
            }
            dependencies.insert(m.mod_id.clone(), deps.into_iter().collect());
        }

        let ranked_suspects = rank_suspects(resolved_mods, extra_evidence);
        let mut session = Self {
            schema: BISECT_STATE_SCHEMA.to_owned(),
            all_mods: all_mods.clone(),
            dependencies,
            good_mods: BTreeSet::new(),
            suspect_mods: all_mods,
            current_test_mods: None,
            original_disabled_mods,
            had_disabled_mods_file,
            ranked_suspects,
            history: Vec::new(),
        };
        session.recompute_next_test();
        session
    }

    /// Computes the transitive ancestor closure of `seeds` (including `seeds` themselves),
    /// returned in canonical `all_mods` load order.
    #[must_use]
    pub fn ancestor_closure(&self, seeds: &BTreeSet<String>) -> Vec<String> {
        let mut closed = seeds.clone();
        let mut stack: Vec<String> = seeds.iter().cloned().collect();
        while let Some(id) = stack.pop() {
            if let Some(deps) = self.dependencies.get(&id) {
                for dep in deps {
                    if closed.insert(dep.clone()) {
                        stack.push(dep.clone());
                    }
                }
            }
        }
        self.all_mods
            .iter()
            .filter(|m| closed.contains(*m))
            .cloned()
            .collect()
    }

    /// Returns the `disabled_mods` set (`original_disabled_mods` unioned with `all_mods \ active`)
    /// to write to `_config/disabled_mods.toml` for the currently staged test step.
    #[must_use]
    pub fn disabled_mods_for_current_step(&self) -> BTreeSet<String> {
        let mut disabled: BTreeSet<String> = self.original_disabled_mods.iter().cloned().collect();
        if let Some(ref test_mods) = self.current_test_mods {
            let active: BTreeSet<&str> = test_mods.iter().map(String::as_str).collect();
            for m in &self.all_mods {
                if !active.contains(m.as_str()) {
                    disabled.insert(m.clone());
                }
            }
        }
        disabled
    }

    /// Records a `good` or `bad` verdict for the currently staged `current_test_mods` and
    /// advances the bisection session to the next optimal DAG-closed midpoint split.
    pub fn record_verdict(&mut self, verdict: BisectVerdict) -> Result<BisectOutcome, String> {
        let Some(tested) = self.current_test_mods.take() else {
            return Ok(self.outcome());
        };
        let tested_set: BTreeSet<String> = tested.iter().cloned().collect();

        match verdict {
            BisectVerdict::Good => {
                // Every mod in `tested` ran without triggering the fault: merge into `good_mods`
                // and remove from `suspect_mods`.
                for m in &tested_set {
                    self.good_mods.insert(m.clone());
                }
                self.suspect_mods.retain(|m| !tested_set.contains(m));
            }
            BisectVerdict::Bad => {
                // The fault reproduced using ONLY `tested`: the culprit lies inside
                // `tested \ good_mods`! Mods outside `tested` are exonerated.
                self.suspect_mods
                    .retain(|m| tested_set.contains(m) && !self.good_mods.contains(m));
            }
        }

        let step = self.history.len() + 1;
        self.history.push(BisectHistoryEntry {
            step,
            tested_mods: tested,
            verdict,
            remaining_suspects: self.suspect_mods.len(),
        });

        self.recompute_next_test();
        Ok(self.outcome())
    }

    /// Returns the current [`BisectOutcome`] (`InProgress`, `Isolated`, or `NoSingleCulprit`).
    #[must_use]
    pub fn outcome(&self) -> BisectOutcome {
        if self.suspect_mods.is_empty() {
            return BisectOutcome::NoSingleCulprit {
                detail: "All active mods passed without reproducing the fault (or the fault requires an interaction between two or more mods that passed separately).".to_owned(),
                steps_taken: self.history.len(),
            };
        }
        if self.suspect_mods.len() == 1 && self.suspect_was_in_bad_probe(&self.suspect_mods[0]) {
            let culprit = self.suspect_mods[0].clone();
            let mut seed = BTreeSet::new();
            seed.insert(culprit.clone());
            let required_ancestors: Vec<String> = self
                .ancestor_closure(&seed)
                .into_iter()
                .filter(|m| m != &culprit)
                .collect();
            return BisectOutcome::Isolated {
                culprit,
                required_ancestors,
                steps_taken: self.history.len(),
            };
        }
        let test_mods = self.current_test_mods.clone().unwrap_or_default();
        let active: BTreeSet<&str> = test_mods.iter().map(String::as_str).collect();
        let disabled_for_step: Vec<String> = self
            .all_mods
            .iter()
            .filter(|m| !active.contains(m.as_str()))
            .cloned()
            .collect();
        let n = self.suspect_mods.len();
        let estimated_steps_left = if n <= 1 {
            1
        } else {
            (usize::BITS - (n - 1).leading_zeros()) as usize
        };
        BisectOutcome::InProgress {
            test_mods,
            disabled_for_step,
            suspects: self.suspect_mods.clone(),
            estimated_steps_left,
        }
    }

    /// `true` once `mod_id` was enabled in at least one probe that came back `bad`.
    fn suspect_was_in_bad_probe(&self, mod_id: &str) -> bool {
        self.history
            .iter()
            .any(|h| h.verdict == BisectVerdict::Bad && h.tested_mods.iter().any(|m| m == mod_id))
    }

    fn recompute_next_test(&mut self) {
        if self.suspect_mods.is_empty() {
            self.current_test_mods = None;
            return;
        }
        if self.history.is_empty() {
            // Baseline: confirm the fault reproduces with every mod enabled before blaming any
            // single mod. A `good` verdict here ends the session with `NoSingleCulprit`.
            self.current_test_mods = Some(self.all_mods.clone());
            return;
        }
        if self.suspect_mods.len() == 1 {
            if self.suspect_was_in_bad_probe(&self.suspect_mods[0]) {
                self.current_test_mods = None;
            } else {
                // Never name a culprit that no failing probe has covered: test it directly.
                let mut seeds = self.good_mods.clone();
                seeds.insert(self.suspect_mods[0].clone());
                self.current_test_mods = Some(self.ancestor_closure(&seeds));
            }
            return;
        }

        // Order suspects by descending suspicion score (breaking ties by topological load order),
        // while always pulling in required ancestors so every candidate subset is DAG-closed
        // and splits `suspect_mods` as close to half (`target = |suspect_mods| / 2`) as possible!
        let score_map: BTreeMap<&str, u32> = self
            .ranked_suspects
            .iter()
            .map(|s| (s.mod_id.as_str(), s.score))
            .collect();
        let suspect_set: BTreeSet<&str> = self.suspect_mods.iter().map(String::as_str).collect();
        let target = (self.suspect_mods.len() / 2).max(1);

        // Build candidate order: highest-score suspects whose suspect-closure size <= remaining
        // budget first, with topological fallback guaranteeing `1 <= chosen_suspects < |suspects|`.
        let mut ordered_candidates: Vec<&str> =
            self.suspect_mods.iter().map(String::as_str).collect();
        ordered_candidates.sort_by(|a, b| {
            let sa = score_map.get(a).copied().unwrap_or(0);
            let sb = score_map.get(b).copied().unwrap_or(0);
            sb.cmp(&sa)
        });

        let mut chosen_seeds = self.good_mods.clone();
        let mut chosen_suspect_count = 0usize;

        for cand in &ordered_candidates {
            if chosen_seeds.contains(*cand) {
                continue;
            }
            let mut trial = chosen_seeds.clone();
            trial.insert((*cand).to_owned());
            let closed = self.ancestor_closure(&trial);
            let suspect_hits = closed
                .iter()
                .filter(|m| suspect_set.contains(m.as_str()))
                .count();
            // Never swallow the entire suspect pool!
            if suspect_hits >= self.suspect_mods.len() {
                continue;
            }
            let cur_dist = chosen_suspect_count.abs_diff(target);
            let new_dist = suspect_hits.abs_diff(target);
            if chosen_suspect_count == 0 || new_dist <= cur_dist {
                chosen_seeds = closed.into_iter().collect();
                chosen_suspect_count = suspect_hits;
                if chosen_suspect_count == target {
                    break;
                }
            }
        }

        // Mathematical DAG guarantee fallback: the first suspect in topological order (`self.suspect_mods[0]`)
        // has all of its ancestors strictly earlier in `all_mods` (hence already in `good_mods`),
        // so `good_mods U {suspect_mods[0]}` has `suspect_hits == 1 < |suspect_mods|`.
        if chosen_suspect_count == 0 {
            let mut fallback = self.good_mods.clone();
            fallback.insert(self.suspect_mods[0].clone());
            chosen_seeds = self.ancestor_closure(&fallback).into_iter().collect();
        }

        self.current_test_mods = Some(self.ancestor_closure(&chosen_seeds));
    }
}

/// Scores active mods by crash/fault likelihood using trust level (`Native` > `GameMemoryAccess` >
/// `Sandboxed`) merged with optional runtime evidence (`attribution.json`, `causal.json`, strikes).
#[must_use]
pub fn rank_suspects(
    resolved_mods: &[ResolvedMod],
    extra_evidence: &BTreeMap<String, (u32, Vec<String>)>,
) -> Vec<BisectSuspectScore> {
    let mut out: Vec<BisectSuspectScore> = resolved_mods
        .iter()
        .map(|m| {
            let trust = m.manifest.trust_level();
            let (mut score, mut reasons) = match trust {
                ModTrustLevel::Native => {
                    (30u32, vec!["loads Tier 3 native DLL plugin(s)".to_owned()])
                }
                ModTrustLevel::GameMemoryAccess => (
                    15u32,
                    vec!["hooks game functions / memory via requires_ids".to_owned()],
                ),
                ModTrustLevel::Sandboxed => (5u32, Vec::new()),
            };
            if let Some((bonus, why)) = extra_evidence.get(&m.mod_id) {
                score = score.saturating_add(*bonus);
                reasons.extend(why.iter().cloned());
            }
            BisectSuspectScore {
                mod_id: m.mod_id.clone(),
                score,
                trust_level: trust,
                reasons,
            }
        })
        .collect();
    out.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.mod_id.cmp(&b.mod_id)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::ModManifest;
    use serde_json::json;

    fn make_mod(id: &str, deps: &[&str], native: bool) -> ResolvedMod {
        let dep_map: serde_json::Map<String, serde_json::Value> =
            deps.iter().map(|d| ((*d).to_owned(), json!("*"))).collect();
        let mut val = json!({
            "schema_version": 1,
            "mod_id": id,
            "name": id,
            "version": "1.0.0",
            "dependencies": dep_map
        });
        if native {
            val["abi_version"] = json!("0.3");
            val["tiers"] = json!({ "plugins": ["plugins/p.dll"] });
        }
        ResolvedMod {
            mod_id: id.to_owned(),
            manifest: ModManifest::from_json_value(val, Some(id), None).unwrap(),
            mod_dir: None,
            real_path: None,
            source_mod_name: None,
            priority: 0,
        }
    }

    #[test]
    fn isolates_every_possible_culprit_in_deep_dependency_dag_without_breaking_deps() {
        // Build a 10-mod DAG including a 4-deep chain (`core -> lib -> combat -> boss`),
        // a diamond (`core -> ui_a`, `core -> ui_b`, `ui_a + ui_b -> hud`), and 3 standalone mods!
        let mods = vec![
            make_mod("m0_core", &[], false),
            make_mod("m1_lib", &["m0_core"], false),
            make_mod("m2_combat", &["m1_lib"], true),
            make_mod("m3_boss", &["m2_combat"], false),
            make_mod("m4_ui_a", &["m0_core"], false),
            make_mod("m5_ui_b", &["m0_core"], false),
            make_mod("m6_hud", &["m4_ui_a", "m5_ui_b"], false),
            make_mod("m7_tex", &[], false),
            make_mod("m8_audio", &[], false),
            make_mod("m9_native_cam", &[], true),
        ];

        for true_culprit in mods.iter().map(|m| m.mod_id.as_str()) {
            let mut session = BisectSessionState::start(
                &mods,
                vec!["already_off".to_owned()],
                true,
                &BTreeMap::new(),
            );
            let mut steps = 0usize;

            loop {
                match session.outcome() {
                    BisectOutcome::InProgress { test_mods, .. } => {
                        steps += 1;
                        assert!(steps <= 10, "took too many steps for {true_culprit}");
                        // Invariant check: `test_mods` MUST contain every dependency of every mod in `test_mods`!
                        let active_set: BTreeSet<&str> =
                            test_mods.iter().map(String::as_str).collect();
                        for m in &mods {
                            if active_set.contains(m.mod_id.as_str()) {
                                for dep in m.manifest.dependencies.keys() {
                                    assert!(
                                        active_set.contains(dep.as_str()),
                                        "step {steps} tested '{}' without required dependency '{dep}'!",
                                        m.mod_id
                                    );
                                }
                            }
                        }

                        let verdict = if active_set.contains(true_culprit) {
                            BisectVerdict::Bad
                        } else {
                            BisectVerdict::Good
                        };
                        session.record_verdict(verdict).unwrap();
                    }
                    BisectOutcome::Isolated { culprit, .. } => {
                        assert_eq!(culprit, true_culprit);
                        assert!(
                            steps <= 6,
                            "expected O(log N) convergence (<= 6 steps for 10 mods, including the full-set baseline), took {steps} for {true_culprit}"
                        );
                        break;
                    }
                    other => panic!("unexpected outcome for {true_culprit}: {other:?}"),
                }
            }
        }
    }

    #[test]
    fn fault_without_any_single_mod_never_blames_an_untested_mod() {
        // The fault happens in vanilla (or needs A and B together): every probe that does not
        // reproduce it must not lead to an innocent mod being named the culprit.
        let mods = vec![make_mod("mod_a", &[], false), make_mod("mod_b", &[], false)];
        let mut session = BisectSessionState::start(&mods, Vec::new(), false, &BTreeMap::new());
        match session.outcome() {
            BisectOutcome::InProgress { test_mods, .. } => {
                assert_eq!(test_mods, vec!["mod_a".to_owned(), "mod_b".to_owned()]);
            }
            other => panic!("expected the full-set baseline first, got {other:?}"),
        }
        let out = session.record_verdict(BisectVerdict::Good).unwrap();
        assert!(
            matches!(out, BisectOutcome::NoSingleCulprit { .. }),
            "{out:?}"
        );

        // Interaction fault: full set bad, each half good -> no single culprit.
        let mut session = BisectSessionState::start(&mods, Vec::new(), false, &BTreeMap::new());
        session.record_verdict(BisectVerdict::Bad).unwrap();
        let mut guard = 0;
        loop {
            guard += 1;
            assert!(guard < 10);
            match session.outcome() {
                BisectOutcome::InProgress { test_mods, .. } => {
                    let both = test_mods.len() == 2;
                    let v = if both {
                        BisectVerdict::Bad
                    } else {
                        BisectVerdict::Good
                    };
                    session.record_verdict(v).unwrap();
                }
                BisectOutcome::Isolated { culprit, .. } => {
                    // Only acceptable if the culprit was part of a failing probe.
                    assert!(session.suspect_was_in_bad_probe(&culprit));
                    break;
                }
                BisectOutcome::NoSingleCulprit { .. } => break,
            }
        }
    }

    #[test]
    fn interface_providers_stay_enabled_with_the_mods_that_require_them() {
        let mut hud = make_mod("hud", &[], false);
        hud.manifest
            .requires_interfaces
            .insert("ui_core/widgets".to_owned(), "^1".to_owned());
        let mods = vec![
            make_mod("ui_core", &[], false),
            make_mod("weather", &[], false),
            hud,
        ];
        for true_culprit in ["ui_core", "weather", "hud"] {
            let mut session = BisectSessionState::start(&mods, Vec::new(), false, &BTreeMap::new());
            loop {
                match session.outcome() {
                    BisectOutcome::InProgress { test_mods, .. } => {
                        if test_mods.iter().any(|m| m == "hud") {
                            assert!(test_mods.iter().any(|m| m == "ui_core"), "{test_mods:?}");
                        }
                        let v = if test_mods.iter().any(|m| m == true_culprit) {
                            BisectVerdict::Bad
                        } else {
                            BisectVerdict::Good
                        };
                        session.record_verdict(v).unwrap();
                    }
                    BisectOutcome::Isolated { culprit, .. } => {
                        assert_eq!(culprit, true_culprit);
                        break;
                    }
                    other => panic!("unexpected outcome {other:?}"),
                }
            }
        }
    }
}
