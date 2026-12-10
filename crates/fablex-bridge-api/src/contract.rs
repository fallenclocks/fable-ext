//! Engine contract suite: the same gameplay and character checks run under
//! `cargo test` against `MockEngineBridge` and in-game against the real
//! bridge (the in-game self-test calls [`run`]).
//!
//! Cases return results instead of asserting, so one broken domain never hides the rest.
//! Each result says whether the domain was mock-backed or native. In-game, a mock-backed
//! domain is reported as `SKIP` ("not implemented natively"), never `PASS`, so an in-game
//! run cannot pass against mock state. A domain the bridge does not expose at all is
//! `SKIP` too.

use serde::{Deserialize, Serialize};

use crate::bridge::EngineBridge;
use crate::domains::CharacterSlot;
use crate::gameplay::GameplayBridge;
use crate::types::EntityHandle;
use crate::vpath::VPath;
use crate::FableCharacterBridge;

/// Whether the bridge under test is the real engine or a mock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Backing {
    /// Talks to the running game.
    Native,
    /// In-memory mock state.
    Mock,
}

/// Where the suite runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Context {
    /// `cargo test`: mock-backed results count.
    UnitTest,
    /// Inside the game: mock-backed results become `SKIP`.
    InGame,
}

/// Outcome of one contract case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    /// The contract held.
    #[serde(rename = "PASS")]
    Pass,
    /// The contract was broken.
    #[serde(rename = "FAIL")]
    Fail,
    /// Could not run here; see `detail`.
    #[serde(rename = "SKIP")]
    Skip,
}

/// One case result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseResult {
    /// Case ID, for example `gameplay.health_roundtrip`.
    pub id: String,
    /// Verdict.
    pub verdict: Verdict,
    /// Domain backing at the time of the run.
    pub backing: Backing,
    /// Short reason.
    pub detail: String,
}

type GameplayCheck = for<'a> fn(&'a (dyn GameplayBridge + 'a)) -> Result<String, String>;
type CharacterCheck = for<'a> fn(&'a (dyn FableCharacterBridge + 'a)) -> Result<String, String>;

fn health_roundtrip(g: &dyn GameplayBridge) -> Result<String, String> {
    let before = g.player_health().map_err(|e| e.to_string())?;
    let max = g.player_max_health().map_err(|e| e.to_string())?;
    let target = (max * 0.5).max(1.0);
    let applied = g.set_player_health(target).map_err(|e| e.to_string())?;
    let read = g.player_health().map_err(|e| e.to_string())?;
    let _ = g.set_player_health(before);
    if (read - applied).abs() > 1e-3 {
        return Err(format!("set {applied}, read back {read}"));
    }
    if g.set_player_health(f64::NAN).is_ok() {
        return Err("NaN health was accepted".to_owned());
    }
    Ok(format!("set {applied:.1} of max {max:.1} and read it back"))
}

fn damage_multiplier_roundtrip(g: &dyn GameplayBridge) -> Result<String, String> {
    let before = g.damage_multiplier().map_err(|e| e.to_string())?;
    g.set_damage_multiplier(2.0).map_err(|e| e.to_string())?;
    let read = g.damage_multiplier().map_err(|e| e.to_string())?;
    let _ = g.set_damage_multiplier(before);
    if (read - 2.0).abs() > 1e-6 {
        return Err(format!("set 2.0, read back {read}"));
    }
    Ok("2.0x applied and restored".to_owned())
}

fn god_mode_toggle(g: &dyn GameplayBridge) -> Result<String, String> {
    let before = g.god_mode().map_err(|e| e.to_string())?;
    g.set_god_mode(!before).map_err(|e| e.to_string())?;
    let flipped = g.god_mode().map_err(|e| e.to_string())?;
    g.set_god_mode(before).map_err(|e| e.to_string())?;
    if flipped == before {
        return Err("god mode did not change".to_owned());
    }
    Ok("toggled and restored".to_owned())
}

fn spawn_item(g: &dyn GameplayBridge) -> Result<String, String> {
    let Some(item) = g.known_item_ids().into_iter().next() else {
        return Err("no known item IDs".to_owned());
    };
    let before = g.item_count(&item).map_err(|e| e.to_string())?;
    g.add_item(&item, 2).map_err(|e| e.to_string())?;
    let after = g.item_count(&item).map_err(|e| e.to_string())?;
    g.remove_item(&item, 2).map_err(|e| e.to_string())?;
    if after != before + 2 {
        return Err(format!("count {before} -> {after} after adding 2"));
    }
    if g.add_item("selftest:no_such_item", 1).is_ok() {
        return Err("unknown item ID was accepted".to_owned());
    }
    Ok(format!("added and removed 2 of {item}"))
}

fn stat_roundtrip(g: &dyn GameplayBridge) -> Result<String, String> {
    let Some(stat) = g.known_stat_ids().into_iter().next() else {
        return Err("no known stat IDs".to_owned());
    };
    let before = g.stat(&stat).map_err(|e| e.to_string())?;
    g.set_stat(&stat, before + 1.0).map_err(|e| e.to_string())?;
    let read = g.stat(&stat).map_err(|e| e.to_string())?;
    let _ = g.set_stat(&stat, before);
    if (read - (before + 1.0)).abs() > 1e-6 {
        return Err(format!("{stat}: set {}, read {read}", before + 1.0));
    }
    Ok(format!("{stat} set and restored"))
}

fn mesh_override(c: &dyn FableCharacterBridge) -> Result<String, String> {
    let path = VPath::new("meshes/selftest/torso.modelbin").map_err(|e| e.to_string())?;
    c.set_slot_mesh_override(EntityHandle::PLAYER, CharacterSlot::Torso, &path)
        .map_err(|e| e.to_string())?;
    let got = c
        .get_slot_mesh_override(EntityHandle::PLAYER, CharacterSlot::Torso)
        .map_err(|e| e.to_string())?;
    c.clear_slot_mesh_override(EntityHandle::PLAYER, CharacterSlot::Torso)
        .map_err(|e| e.to_string())?;
    let cleared = c
        .get_slot_mesh_override(EntityHandle::PLAYER, CharacterSlot::Torso)
        .map_err(|e| e.to_string())?;
    if got.as_ref() != Some(&path) {
        return Err(format!("read back {got:?}"));
    }
    if cleared.is_some() {
        return Err("override still set after clear".to_owned());
    }
    Ok("torso mesh set, read back and cleared".to_owned())
}

fn morph_weight(c: &dyn FableCharacterBridge) -> Result<String, String> {
    c.set_morph_weight(EntityHandle::PLAYER, "selftest_morph", 0.75)
        .map_err(|e| e.to_string())?;
    let w = c
        .get_morph_weight(EntityHandle::PLAYER, "selftest_morph")
        .map_err(|e| e.to_string())?;
    let _ = c.set_morph_weight(EntityHandle::PLAYER, "selftest_morph", 0.0);
    if (w - 0.75).abs() > 1e-4 {
        return Err(format!("set 0.75, read {w}"));
    }
    Ok("morph weight set and read back".to_owned())
}

const GAMEPLAY_CASES: &[(&str, GameplayCheck)] = &[
    ("gameplay.health_roundtrip", health_roundtrip),
    ("gameplay.damage_multiplier", damage_multiplier_roundtrip),
    ("gameplay.god_mode", god_mode_toggle),
    ("gameplay.spawn_item", spawn_item),
    ("gameplay.stat_roundtrip", stat_roundtrip),
];

const CHARACTER_CASES: &[(&str, CharacterCheck)] = &[
    ("character.mesh_override", mesh_override),
    ("character.morph_weight", morph_weight),
];

/// Every case ID, in run order.
#[must_use]
pub fn case_ids() -> Vec<&'static str> {
    GAMEPLAY_CASES
        .iter()
        .map(|(id, _)| *id)
        .chain(CHARACTER_CASES.iter().map(|(id, _)| *id))
        .collect()
}

fn push_case(
    out: &mut Vec<CaseResult>,
    id: &str,
    present: bool,
    backing: Backing,
    context: Context,
    missing: &str,
    check: impl FnOnce() -> Result<String, String>,
) {
    let (verdict, detail) = if !present {
        (Verdict::Skip, missing.to_owned())
    } else if backing == Backing::Mock && context == Context::InGame {
        (
            Verdict::Skip,
            "mock-backed on this build (not implemented natively)".to_owned(),
        )
    } else {
        match check() {
            Ok(detail) => (Verdict::Pass, detail),
            Err(detail) => (Verdict::Fail, detail),
        }
    };
    out.push(CaseResult {
        id: id.to_owned(),
        verdict,
        backing,
        detail,
    });
}

/// Runs the whole suite against `bridge`.
///
/// `backing` is what the caller knows about the bridge: the in-game runtime passes
/// [`Backing::Native`] only for domains implemented against the game.
#[must_use]
pub fn run(bridge: &dyn EngineBridge, backing: Backing, context: Context) -> Vec<CaseResult> {
    let mut out = Vec::new();
    let gameplay = bridge.query_gameplay();
    for (id, check) in GAMEPLAY_CASES {
        push_case(
            &mut out,
            id,
            gameplay.is_some(),
            backing,
            context,
            "gameplay functions are not mapped on this build",
            || gameplay.map_or_else(|| Err(String::new()), check),
        );
    }
    let character = bridge.query_rpg_domain().and_then(|r| r.character());
    for (id, check) in CHARACTER_CASES {
        push_case(
            &mut out,
            id,
            character.is_some(),
            backing,
            context,
            "character domain not implemented on this build",
            || character.map_or_else(|| Err(String::new()), check),
        );
    }
    out
}

/// Counts `(pass, fail, skip)`.
#[must_use]
pub fn tally(results: &[CaseResult]) -> (usize, usize, usize) {
    results
        .iter()
        .fold((0, 0, 0), |(p, f, s), r| match r.verdict {
            Verdict::Pass => (p + 1, f, s),
            Verdict::Fail => (p, f + 1, s),
            Verdict::Skip => (p, f, s + 1),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::MockEngineBridge;

    #[test]
    fn mock_passes_every_case_under_cargo_test() {
        let bridge = MockEngineBridge::new()
            .with_mock_gameplay()
            .with_all_mock_domains();
        let results = run(&bridge, Backing::Mock, Context::UnitTest);
        assert_eq!(results.len(), case_ids().len());
        for r in &results {
            assert_eq!(r.verdict, Verdict::Pass, "{}: {}", r.id, r.detail);
        }
    }

    #[test]
    fn mock_backed_results_skip_in_game() {
        let bridge = MockEngineBridge::new()
            .with_mock_gameplay()
            .with_all_mock_domains();
        let results = run(&bridge, Backing::Mock, Context::InGame);
        assert!(results.iter().all(|r| r.verdict == Verdict::Skip));
        assert_eq!(tally(&results), (0, 0, results.len()));
    }

    #[test]
    fn missing_domains_skip() {
        let bridge = MockEngineBridge::new();
        let results = run(&bridge, Backing::Native, Context::InGame);
        assert!(results
            .iter()
            .filter(|r| r.id.starts_with("gameplay."))
            .all(|r| r.verdict == Verdict::Skip && r.detail.contains("not mapped")));
    }
}
