//! `fablex check` — validates manifests, load order, `.patch.json`, Lua 5.4 syntax,
//! ForzaTech binary asset headers, and mesh lint (`FX-E101`–`FX-E401`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use fablex_bridge_api::VPath;
use fablex_bxml::game_files::{GameFiles, GameFilesOptions, NameMatch};
use fablex_formats::{inspect_file, AssetInspection, SltInspection};
use fablex_scene::{
    check_mods_dir, CheckReport, Diagnostic, ErrorCode, GameFilesChecked, ModManifest, NotChecked,
    PatchDocument, SceneCheckOptions, Severity,
};

use crate::cli::CheckArgs;
use crate::schemas::{SchemaKind, SchemaSuite};

/// Canonical ForzaTech binary extensions validated under `<mod_dir>/assets/`.
pub const FORZATECH_EXTENSIONS: &[&str] = &[
    "modelbin",
    "swatchbin",
    "pb",
    "materialbin",
    "shaderbin",
    "bxml",
    "str",
    "zip",
    "minizip",
    "slt",
];

/// Loads every resolved mod's character data and the user's exclusion list, as the runtime
/// does, and validates body package mesh headers (`FX-E203`). Returns the data and its
/// diagnostics (`FX-E601`..`FX-I613`, `FX-E203`).
pub fn load_character_data(
    mods_dir: &Path,
    resolved: &[fablex_scene::ResolvedMod],
) -> (fablex_character::CharacterData, Vec<Diagnostic>) {
    let inputs: Vec<fablex_character::CharacterModInput> = resolved
        .iter()
        .filter_map(|m| {
            m.mod_dir
                .as_ref()
                .map(|d| fablex_character::CharacterModInput {
                    mod_id: m.mod_id.clone(),
                    mod_dir: d.clone(),
                })
        })
        .collect();
    let (exclusions, mut diags) = fablex_character::CharacterData::load_exclusions(mods_dir);
    let (data, more) = fablex_character::CharacterData::load(
        &inputs,
        exclusions,
        fablex_character::CustomConditions::new(),
        &fablex_character::NoMeshBones,
    );
    diags.extend(more);
    for pkg in data.bodies().packages.values() {
        for (_, file) in &pkg.files {
            let is_mesh = file
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("modelbin"));
            if !is_mesh || file.starts_with(inputs_dir(&inputs, &pkg.mod_id).join("assets")) {
                // Files under assets/ are already checked with the rest of the mod's assets.
                continue;
            }
            let bad = match inspect_file(file) {
                Ok(AssetInspection::Unknown { .. }) => Some("not a ForzaTech .modelbin".to_owned()),
                Ok(_) => None,
                Err(e) => Some(e.to_string()),
            };
            if let Some(why) = bad {
                diags.push(
                    Diagnostic::new(
                        ErrorCode::FxE203,
                        Severity::Error,
                        format!("Body package '{}' ships a damaged mesh", pkg.def.id),
                        vec![pkg.mod_id.clone()],
                        format!("'{}': {why}", file.display()),
                        "Re-export the mesh as a valid .modelbin.",
                    )
                    .with_location(file.display().to_string()),
                );
            }
        }
    }
    (data, diags)
}

fn inputs_dir(inputs: &[fablex_character::CharacterModInput], mod_id: &str) -> PathBuf {
    inputs
        .iter()
        .find(|m| m.mod_id == mod_id)
        .map(|m| m.mod_dir.clone())
        .unwrap_or_default()
}

/// Builds the actor facts for `--explain-template`.
pub fn explain_facts(
    template: &str,
    facts: &[String],
    wear: &[String],
    actor_id: Option<u64>,
) -> Result<
    (
        fablex_bridge_api::ActorFacts,
        Vec<fablex_bridge_api::EquippedItem>,
    ),
    String,
> {
    let mut f = fablex_bridge_api::ActorFacts {
        template_id: template.to_owned(),
        id: fablex_bridge_api::PersistentActorId(actor_id.unwrap_or(0)),
        ..Default::default()
    };
    for kv in facts {
        let (k, v) = kv
            .split_once('=')
            .ok_or_else(|| format!("--explain-fact '{kv}': expected name=value"))?;
        match k {
            "body_type" => f.body_type = v.to_owned(),
            "species" => f.species = v.to_owned(),
            "faction" => f.faction = v.to_owned(),
            "area" => f.area = v.to_owned(),
            "age_class" => {
                f.age_class = fablex_bridge_api::AgeClass::parse(v)
                    .ok_or_else(|| format!("--explain-fact age_class={v}: use adult, child or unknown"))?;
            }
            other => {
                return Err(format!(
                    "--explain-fact: unknown fact '{other}' (body_type, species, faction, age_class, area)"
                ))
            }
        }
    }
    let equipment = wear
        .iter()
        .map(|kv| {
            kv.split_once('=')
                .map(|(slot, item)| fablex_bridge_api::EquippedItem {
                    slot: slot.to_owned(),
                    item_id: item.to_owned(),
                })
                .ok_or_else(|| format!("--explain-wear '{kv}': expected slot=item"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((f, equipment))
}

fn run_explain_template(args: &CheckArgs, template: &str) -> Result<bool, String> {
    let report = run_check_pipeline_with(
        &args.mods_dir,
        args.load_order.as_deref(),
        args.game_build.as_deref(),
        args.strict,
        None,
    )?;
    let outcome = check_mods_dir(
        &args.mods_dir,
        &SceneCheckOptions {
            load_order_path: args.load_order.clone(),
            game_build: args.game_build.clone(),
            available_domains: None,
            available_capabilities: None,
            base_documents: BTreeMap::new(),
            strict: args.strict,
            excluded_mods: Default::default(),
            known_base_items: None,
            pipeline_winners: load_pipeline_winners(&args.mods_dir),
            ..SceneCheckOptions::default()
        },
    );
    let (data, _) = load_character_data(&args.mods_dir, &outcome.resolved_mods);
    let (facts, equipment) = explain_facts(
        template,
        &args.explain_facts,
        &args.explain_wear,
        args.explain_actor_id,
    )?;
    let mut out = data.explain_template(facts, equipment, args.explain_seed.unwrap_or(0));
    if args.explain_actor_id.is_none() {
        // Without an actor ID the pick is only an example: say so.
        if let Some(body) = out
            .get_mut("body")
            .and_then(serde_json::Value::as_object_mut)
        {
            body.insert(
                "note".into(),
                "weighted and chance picks depend on the actor; pass --explain-actor-id for the exact pick".into(),
            );
        }
    }
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
        );
    } else {
        print_explain_template(&out);
    }
    Ok(report.ok)
}

fn print_explain_template(out: &serde_json::Value) {
    let s = |v: &serde_json::Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
    println!("Template: {}", s(&out["template"]));
    if let Some(tags) = out["tags"].as_array() {
        println!(
            "Tags: {}",
            tags.iter().map(s).collect::<Vec<_>>().join(", ")
        );
    }
    if !out["excluded_by"].is_null() {
        println!(
            "Excluded by the user's exclusion list: {}",
            s(&out["excluded_by"])
        );
    }
    let rules = out["body_rules"].as_array().cloned().unwrap_or_default();
    if rules.is_empty() {
        println!("Body rules: none match");
    } else {
        println!("Body rules that match, winner first:");
        for r in &rules {
            let picks: Vec<String> = r["picks"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|p| format!("{} (weight {})", s(&p["package"]), p["weight"]))
                .collect();
            println!(
                "  {}  mod {}  priority {}  {}: {}",
                s(&r["rule"]),
                s(&r["mod"]),
                r["priority"],
                s(&r["specificity"]),
                picks.join(", ")
            );
        }
    }
    let body = &out["body"];
    println!(
        "Body: {}  ({})",
        body["value"].as_str().unwrap_or("vanilla"),
        s(&body["reason"])
    );
    if let Some(code) = body["code"].as_str() {
        println!("  code: {code} (fablex explain {code})");
    }
    if let Some(note) = body["note"].as_str() {
        println!("  note: {note}");
    }
}

/// Executes `fablex check <mods_dir> [--json] [--load-order <path>] [--game-build <ver>] [--strict]`.
pub fn execute(args: &CheckArgs) -> Result<bool, String> {
    if let Some(template) = args.explain_template.as_deref() {
        return run_explain_template(args, template);
    }
    let capabilities = args.capabilities.as_deref().map(parse_capability_list);
    let game = args
        .game
        .as_deref()
        .map(|dir| open_game_files(dir, &args.mods_dir))
        .transpose()?;
    let mut report = run_check_pipeline_from(
        &args.mods_dir,
        &SceneCheckOptions {
            load_order_path: args.load_order.clone(),
            game_build: args.game_build.clone(),
            available_capabilities: capabilities.clone(),
            strict: args.strict,
            pipeline_winners: load_pipeline_winners(&args.mods_dir),
            ..SceneCheckOptions::default()
        },
        game.as_ref(),
    )?;

    if let Some(perm_count) = args.permute.filter(|&n| n > 0) {
        let seed = args.seed.unwrap_or(1);
        let perm_diags = run_check_permutations(
            &args.mods_dir,
            args.load_order.as_deref(),
            args.game_build.as_deref(),
            capabilities,
            perm_count,
            seed,
        )?;
        if !perm_diags.is_empty() {
            let mut all_diags = report.diagnostics;
            all_diags.extend(perm_diags);
            let ratings = report.content_ratings;
            let trust_levels = report.trust_levels;
            let game_files = report.game_files;
            report = CheckReport::from_parts(report.load_order, all_diags, args.strict)
                .with_content_ratings(ratings.iter().map(|(id, r)| (id.as_str(), *r)))
                .with_trust_levels(trust_levels.iter().map(|(id, t)| (id.as_str(), *t)));
            report.game_files = game_files;
        }
    }

    if args.json {
        let (player_off, _) = crate::commands::bisect::load_disabled_mods(&args.mods_dir);
        report.switched_off = crate::mod_library::simulate_boot(
            &args.mods_dir,
            SceneCheckOptions {
                load_order_path: args.load_order.clone(),
                game_build: args.game_build.clone(),
                excluded_mods: player_off,
                ..SceneCheckOptions::default()
            },
        )
        .1;
        let json_out = serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize check report JSON: {e}"))?;
        println!("{json_out}");
    } else {
        print_human_report(&report);
    }

    Ok(report.ok)
}

/// Evaluates a compiled `PatchPlan`'s cells over a deterministic probe base value (`100.0`)
/// so load-order-dependent override ties surface across permutations (`F-78`).
fn evaluate_plan_cells(plan: &fablex_scene::PatchPlan) -> BTreeMap<String, String> {
    use fablex_bridge_api::{resolve_value, FixedTrace, Op, PhasedContribution, ValueDomain};
    use fablex_scene::PlannedOp;

    const PROBE_BASE: f64 = 100.0;
    let mut out = BTreeMap::new();
    for cell in &plan.cells {
        let selector_key = cell.selector.canonical_key().to_owned();
        let all_numeric = cell.contributions.iter().all(|c| match &c.op {
            PlannedOp::Override { value, .. } => value.as_f64().is_some(),
            PlannedOp::Add(v) | PlannedOp::Multiply(v) => v.as_f64().is_some(),
            PlannedOp::Clamp { .. } => true,
            PlannedOp::Remove => false,
        });
        if all_numeric {
            let mut phased = Vec::with_capacity(cell.contributions.len());
            for c in &cell.contributions {
                let op = match &c.op {
                    PlannedOp::Override {
                        value,
                        priority,
                        weak,
                    } => Op::Override {
                        value: value.as_f64().unwrap_or(PROBE_BASE),
                        priority: *priority,
                        weak: *weak,
                    },
                    PlannedOp::Add(v) => Op::Add(v.as_f64().unwrap_or(0.0)),
                    PlannedOp::Multiply(v) => Op::Multiply(v.as_f64().unwrap_or(1.0)),
                    PlannedOp::Clamp { min, max } => Op::Clamp {
                        min: *min,
                        max: *max,
                    },
                    PlannedOp::Remove => continue,
                };
                phased.push(PhasedContribution {
                    owner: c.mod_id.as_str(),
                    load_index: c.load_index,
                    op,
                });
            }
            let mut trace = FixedTrace::<64>::default();
            let res = resolve_value(
                PROBE_BASE,
                ValueDomain::FLOAT,
                &mut phased,
                Some(&mut trace),
            );
            out.insert(selector_key, format!("num:{:.12}", res.value));
        } else {
            // Non-numeric override / remove: pick winning override by (strong, priority, load_index, op_seq).
            let mut winner: Option<((bool, i32, u32, u32), String)> = None;
            for c in &cell.contributions {
                let cand = match &c.op {
                    PlannedOp::Override {
                        value,
                        priority,
                        weak,
                    } => Some((
                        (!*weak, *priority, c.load_index, c.op_seq),
                        value.to_string(),
                    )),
                    PlannedOp::Remove => {
                        Some(((true, 0, c.load_index, c.op_seq), "<removed>".to_owned()))
                    }
                    _ => None,
                };
                if let Some((rank, repr)) = cand {
                    if winner.as_ref().is_none_or(|(best, _)| rank > *best) {
                        winner = Some((rank, repr));
                    }
                }
            }
            if let Some((_, repr)) = winner {
                out.insert(selector_key, format!("val:{repr}"));
            }
        }
    }
    out
}

/// Minimal no-op [`fablex_bridge_api::EngineBridge`] for evaluating standing Lua value
/// pipelines during `fablex check --permute` without linking the mock feature.
struct PermuteProbeBridge;

impl fablex_bridge_api::EngineBridge for PermuteProbeBridge {
    fn build_info(&self) -> fablex_bridge_api::GameBuildInfo {
        fablex_bridge_api::GameBuildInfo::default()
    }

    fn mount_virtual_override(
        &self,
        _vpath: &VPath,
        _source: fablex_bridge_api::OverrideSource,
    ) -> fablex_bridge_api::BridgeResult<fablex_bridge_api::OverrideHandle> {
        Ok(fablex_bridge_api::OverrideHandle(1))
    }

    fn unmount_virtual_override(
        &self,
        _handle: fablex_bridge_api::OverrideHandle,
    ) -> fablex_bridge_api::BridgeResult<()> {
        Ok(())
    }

    fn resolve_signature(
        &self,
        pattern: &fablex_bridge_api::BytePattern,
    ) -> fablex_bridge_api::BridgeResult<usize> {
        Err(fablex_bridge_api::BridgeError::SignatureUnresolved {
            pattern: pattern.to_string(),
        })
    }

    fn register_callback(
        &self,
        _hook_point: fablex_bridge_api::HookPoint,
        _priority: i32,
        _cb: fablex_bridge_api::CallbackFn,
    ) -> fablex_bridge_api::BridgeResult<fablex_bridge_api::CallbackHandle> {
        Ok(fablex_bridge_api::CallbackHandle(1))
    }

    fn unregister_callback(
        &self,
        _handle: fablex_bridge_api::CallbackHandle,
    ) -> fablex_bridge_api::BridgeResult<()> {
        Ok(())
    }

    fn query_rpg_domain(&self) -> Option<&dyn fablex_bridge_api::FableRpgBridge> {
        None
    }
}

/// Evaluates all patch targets and standing Lua value pipelines under `order`.
fn snapshot_order_outcomes(
    order: &[fablex_scene::ResolvedMod],
    game_build: Option<&str>,
    pipeline_winners: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut outcomes = BTreeMap::new();
    let loaded_mods: BTreeSet<String> = order.iter().map(|m| m.mod_id.clone()).collect();

    // 1. Collect and plan every `.patch.json` target in this load order.
    let mut patches_by_target: BTreeMap<VPath, Vec<fablex_scene::ModPatch>> = BTreeMap::new();
    for resolved in order {
        let Some(ref mod_dir) = resolved.mod_dir else {
            continue;
        };
        let Some(ref tiers) = resolved.manifest.tiers else {
            continue;
        };
        for rel in &tiers.patches {
            let path = mod_dir.join(rel.as_str());
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let loc = path.display().to_string();
            let Ok(doc) = PatchDocument::from_json_str(&raw, &resolved.mod_id, Some(&loc)) else {
                continue;
            };
            let vpath = doc.target.clone();
            patches_by_target
                .entry(vpath)
                .or_default()
                .push(fablex_scene::ModPatch {
                    mod_id: resolved.mod_id.clone(),
                    document: doc,
                    source_location: Some(loc),
                });
        }
    }
    for (target, patches) in &patches_by_target {
        let (plan, _) = fablex_scene::PatchEngine::plan(target, patches, &loaded_mods, game_build);
        for (selector, val) in evaluate_plan_cells(&plan) {
            outcomes.insert(format!("patch:{}::{selector}", target.as_str()), val);
        }
    }

    // 2. Evaluate standing Lua value pipelines if any mod ships scripts.
    let has_scripts = order.iter().any(|m| {
        m.manifest
            .tiers
            .as_ref()
            .is_some_and(|t| !t.scripts.is_empty())
            || m.mod_dir
                .as_deref()
                .and_then(fablex_script::default_entry_script)
                .is_some()
    });
    if has_scripts {
        let host = fablex_script::ScriptHost::new(fablex_script::ScriptHostOptions {
            engine_bridge: std::sync::Arc::new(PermuteProbeBridge),
            multiplexer: std::sync::Arc::new(fablex_scene::CallbackMultiplexer::new()),
            cosave: std::sync::Arc::new(std::sync::Mutex::new(fablex_sdk::CoSaveStore::new())),
            config_override_dir: None,
        });
        host.pipelines()
            .set_pinned_winners(pipeline_winners.clone());
        let order_ids: Vec<String> = order.iter().map(|m| m.mod_id.clone()).collect();
        host.pipelines().set_load_order(&order_ids);
        for m in order {
            host.pipelines()
                .set_declared_overrides(&m.mod_id, m.manifest.pipeline_overrides.iter().cloned());
        }
        host.load_resolved_mods(order, None);
        let ctx = fablex_bridge_api::HookContext::new(fablex_bridge_api::HookPoint::Tick);
        for seam in fablex_bridge_api::BUILTIN_SEAMS {
            let res = host.evaluate_pipeline(seam.id, 100.0, &ctx);
            outcomes.insert(
                format!("pipeline:{}", seam.id),
                format!("num:{:.12}", res.value),
            );
        }
    }

    outcomes
}

/// Runs `fablex check --permute N --seed S` (`F-78`): shuffles valid load orders inside solver
/// constraints and reports any patch target cell or standing value pipeline seam whose result
/// depends on load order.
pub fn run_check_permutations(
    mods_dir: &Path,
    load_order_path: Option<&Path>,
    game_build: Option<&str>,
    capabilities: Option<BTreeSet<String>>,
    perm_count: usize,
    seed: u64,
) -> Result<Vec<Diagnostic>, String> {
    let pipeline_winners = load_pipeline_winners(mods_dir);
    let opts = SceneCheckOptions {
        load_order_path: load_order_path.map(Path::to_path_buf),
        game_build: game_build.map(str::to_owned),
        available_domains: None,
        available_capabilities: capabilities,
        base_documents: BTreeMap::new(),
        strict: false,
        excluded_mods: Default::default(),
        known_base_items: None,
        pipeline_winners: pipeline_winners.clone(),
        ..SceneCheckOptions::default()
    };
    let outcome = check_mods_dir(mods_dir, &opts);
    if outcome.resolved_mods.len() < 2 {
        return Ok(Vec::new());
    }
    let orders = fablex_scene::generate_valid_load_orders(&outcome.resolved_mods, perm_count, seed);
    if orders.len() < 2 {
        return Ok(Vec::new());
    }
    let baseline_order: Vec<String> = orders[0].iter().map(|m| m.mod_id.clone()).collect();
    let baseline = snapshot_order_outcomes(&orders[0], game_build, &pipeline_winners);

    let mut reported_keys: BTreeSet<String> = BTreeSet::new();
    let mut diagnostics = Vec::new();
    for (idx, order) in orders.iter().enumerate().skip(1) {
        let cur_order: Vec<String> = order.iter().map(|m| m.mod_id.clone()).collect();
        let snap = snapshot_order_outcomes(order, game_build, &pipeline_winners);
        for (key, base_val) in &baseline {
            if let Some(cur_val) = snap.get(key) {
                if cur_val != base_val && reported_keys.insert(key.clone()) {
                    diagnostics.push(Diagnostic::new(
                        ErrorCode::FxE210,
                        Severity::Error,
                        format!(
                            "Load-order dependent result on '{key}' across --permute {perm_count} (seed={seed})"
                        ),
                        cur_order.clone(),
                        format!(
                            "Permutation #{idx} ({cur_order:?}) produced {cur_val}, whereas baseline order ({baseline_order:?}) produced {base_val}."
                        ),
                        "Replace competing `set` overrides with commutative `add` / `multiply` / `clamp` or `set_if_default`, add an explicit priority / `load_after` constraint, or pin a winner under `[pipelines.winners]`.",
                    ));
                }
            }
        }
    }
    Ok(diagnostics)
}

/// Reads `[pipelines.winners]` from `<mods_dir>/_config/fablex.toml` if present.
pub(crate) fn load_pipeline_winners(mods_dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let cfg_path = mods_dir.join("_config").join("fablex.toml");
    let Ok(raw) = fs::read_to_string(&cfg_path) else {
        return out;
    };
    let Ok(val) = toml::from_str::<toml::Value>(&raw) else {
        return out;
    };
    if let Some(winners) = val
        .get("pipelines")
        .and_then(toml::Value::as_table)
        .and_then(|t| t.get("winners"))
        .and_then(toml::Value::as_table)
    {
        for (seam, mod_id) in winners {
            if let Some(id) = mod_id.as_str() {
                if !seam.trim().is_empty() && !id.trim().is_empty() {
                    out.insert(seam.trim().to_owned(), id.trim().to_owned());
                }
            }
        }
    }
    out
}

/// Parses `--capabilities a.b,c.d` into a set that also holds the core's own capabilities.
#[must_use]
pub fn parse_capability_list(raw: &str) -> BTreeSet<String> {
    let mut caps = fablex_bridge_api::CapabilitySet::core().to_set();
    caps.extend(
        raw.split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
    );
    caps
}

/// Runs the complete `fablex check` pipeline and returns a structured [`CheckReport`].
///
/// `required_capabilities` is not checked; see [`run_check_pipeline_with`].
pub fn run_check_pipeline(
    mods_dir: &Path,
    load_order_path: Option<&Path>,
    game_build: Option<&str>,
    strict: bool,
) -> Result<CheckReport, String> {
    run_check_pipeline_with(mods_dir, load_order_path, game_build, strict, None)
}

/// Runs the complete `fablex check` pipeline. With `capabilities`, each mod's
/// `required_capabilities` is checked against that set (`FX-E111`).
pub fn run_check_pipeline_with(
    mods_dir: &Path,
    load_order_path: Option<&Path>,
    game_build: Option<&str>,
    strict: bool,
    capabilities: Option<BTreeSet<String>>,
) -> Result<CheckReport, String> {
    run_check_pipeline_from(
        mods_dir,
        &SceneCheckOptions {
            load_order_path: load_order_path.map(Path::to_path_buf),
            game_build: game_build.map(str::to_owned),
            available_capabilities: capabilities,
            strict,
            pipeline_winners: load_pipeline_winners(mods_dir),
            ..SceneCheckOptions::default()
        },
        None,
    )
}

/// Checks a player's installed mods the way the game reads them: mods the player switched off
/// are left out, and a manifest made for a newer FableExt says so (`FX-E117`) instead of being
/// called broken.
pub fn run_player_check_pipeline(
    mods_dir: &Path,
    game_build: Option<&str>,
) -> Result<CheckReport, String> {
    let (disabled, _) = crate::commands::bisect::load_disabled_mods(mods_dir);
    run_check_pipeline_from(
        mods_dir,
        &SceneCheckOptions {
            game_build: game_build.map(str::to_owned),
            excluded_mods: disabled,
            runtime_manifest_mode: true,
            pipeline_winners: load_pipeline_winners(mods_dir),
            ..SceneCheckOptions::default()
        },
        None,
    )
}

/// How long [`open_game_files`] lets the search of the game's folder take. Nobody waits for a
/// game to start here, so this is longer than the runtime's limit.
const GAME_SEARCH_LIMIT: Duration = Duration::from_secs(120);

/// The game's own files below `game_dir`, for [`run_check_pipeline_from`]. Finds them as the
/// runtime does. Reads only: it writes neither to the game's folder nor to `mods_dir`.
///
/// Keep the result to check again without a second search.
///
/// # Errors
/// When `game_dir` is not a folder.
pub fn open_game_files(game_dir: &Path, mods_dir: &Path) -> Result<Arc<GameFiles>, String> {
    Ok(Arc::new(game_files(game_dir, mods_dir)?.with_all_names()))
}

/// The game's own files below `game_dir`, without those of mods.
pub(crate) fn game_files(game_dir: &Path, mods_dir: &Path) -> Result<GameFiles, String> {
    let real = |dir: &Path| {
        dir.canonicalize()
            .map_err(|e| format!("cannot open the game folder {}: {e}", dir.display()))
    };
    let root = real(game_dir)?;
    if !root.is_dir() {
        return Err(format!("{} is not a folder", game_dir.display()));
    }
    // The checked mods can lie in the game's folder outside FableExtMods.
    let skip = [root.join("FableExtMods"), mods_dir.to_owned()]
        .iter()
        .filter_map(|dir| dir.canonicalize().ok())
        .collect();
    Ok(GameFiles::new(
        vec![root],
        GameFilesOptions {
            skip,
            archive_index: None,
            search_limit: GAME_SEARCH_LIMIT,
        },
    ))
}

/// The whole `fablex check` pipeline with every option. With `game`, patches and replacement
/// files are compared with the game's own files (`FX-W217` to `FX-W219`,
/// [`CheckReport::game_files`]).
///
/// # Errors
/// When a built-in schema does not compile.
pub fn run_check_pipeline_from(
    mods_dir: &Path,
    base_opts: &SceneCheckOptions,
    game: Option<&Arc<GameFiles>>,
) -> Result<CheckReport, String> {
    let schemas = SchemaSuite::compile()?;

    let with_game;
    let base_opts = if let Some(files) = game {
        with_game = SceneCheckOptions {
            originals: Some(files.clone()),
            // Plans the patches of `.slt` databases instead of calling them unpatchable.
            live_databases: true,
            ..base_opts.clone()
        };
        &with_game
    } else {
        base_opts
    };
    let outcome = fablex_bxml::check_mods_dir(mods_dir, base_opts);

    let mut diagnostics = outcome.report.diagnostics;

    // 1. Strict JSON Schema parity validation on load_order, manifests, and patches.
    let effective_lo = base_opts.load_order_path.clone().or_else(|| {
        let candidate = mods_dir.join("fablex_load_order.json");
        candidate.is_file().then_some(candidate)
    });
    if let Some(ref lo_path) = effective_lo {
        validate_load_order_json_schema(&schemas, lo_path, &mut diagnostics);
    }

    let mut shipped_assets = Vec::new();
    for resolved in &outcome.resolved_mods {
        if let Some(ref mod_dir) = resolved.mod_dir {
            let mf_path = mod_dir.join("manifest.json");
            validate_manifest_json_schema(&schemas, &mf_path, &resolved.mod_id, &mut diagnostics);

            for patch_file in collect_mod_patch_files(mod_dir, &resolved.manifest) {
                validate_patch_json_schema(
                    &schemas,
                    &patch_file,
                    &resolved.mod_id,
                    &mut diagnostics,
                );
            }
            validate_mod_world_and_quest_schemas(
                &schemas,
                &resolved.mod_id,
                mod_dir,
                &mut diagnostics,
            );

            // 2. Tier 2 Lua 5.4 syntax checks (FX-E401).
            diagnostics.extend(fablex_script::check_mod_scripts(
                &resolved.mod_id,
                mod_dir,
                &resolved.manifest,
            ));

            // 3. Tier 1 ForzaTech binary asset header & D3D12 texture validation (FX-E203).
            validate_mod_assets(&resolved.mod_id, mod_dir, &mut diagnostics);

            // 3b. Mesh lint on decoded `.modelbin` files (FX-E220..FX-E232).
            let (paths, _not_decoded) =
                crate::mesh::lint_mod_meshes(&resolved.mod_id, mod_dir, &mut diagnostics);
            shipped_assets.extend(paths);

            // 4. Optional config.ui.toml settings description (FX-E113 / FX-E114).
            validate_config_ui(&schemas, &resolved.mod_id, mod_dir, &mut diagnostics);
        }
    }

    // 4b. Native plugins that probably read struct fields at raw offsets (FX-E305).
    if let Some(table) = load_id_table(mods_dir) {
        for resolved in &outcome.resolved_mods {
            diagnostics.extend(check_field_ids(
                &resolved.mod_id,
                &resolved.manifest,
                &table,
                resolved.mod_dir.as_deref(),
            ));
        }
    }

    // 4c. Two mods (or a mod and FableExt) binding the same key by default (FX-E115).
    let mut key_uses = fablex_bridge_api::reserved_key_uses();
    for resolved in &outcome.resolved_mods {
        key_uses.extend(mod_default_key_uses(
            &resolved.mod_id,
            &resolved.manifest,
            resolved.mod_dir.as_deref(),
        ));
    }
    diagnostics.extend(keybind_conflict_diagnostics(&key_uses));

    // 4d. Native plugin PE64 import-table checks: missing DLLs (FX-E406) and dynamic
    // Visual C++ runtime warnings (FX-W406, `#280`).
    let game_dir_opt = mods_dir.parent();
    for resolved in &outcome.resolved_mods {
        if let Some(ref mod_dir) = resolved.mod_dir {
            diagnostics.extend(check_native_plugin_dll_deps(
                &resolved.mod_id,
                mod_dir,
                &resolved.manifest,
                game_dir_opt,
            ));
        }
    }

    // 5. Asset paths that differ only by letter case (FX-E233).
    diagnostics.extend(crate::mesh::lint::case_only_path_collisions(
        &shipped_assets,
        &[],
    ));

    // 6. Character data: tags, body packages, rules, exclusion list (FX-E6xx).
    let (_, character_diags) = load_character_data(mods_dir, &outcome.resolved_mods);
    diagnostics.extend(character_diags);

    let ratings = outcome.report.content_ratings;
    let trust_levels = outcome.report.trust_levels;
    let game_files = game.map(|files| {
        let mut checked = GameFilesChecked {
            found: outcome
                .traces
                .keys()
                .filter(|target| files.has_found(target))
                .map(|target| target.as_str().to_owned())
                .collect(),
            replaced: 0,
            not_checked: outcome
                .database_plans
                .keys()
                .map(|target| NotChecked {
                    path: target.as_str().to_owned(),
                    why: ".slt patches are only compared in the running game".to_owned(),
                })
                .collect(),
        };
        for resolved in &outcome.resolved_mods {
            if let Some(mod_dir) = &resolved.mod_dir {
                check_replaced_names(
                    &resolved.mod_id,
                    mod_dir,
                    files,
                    &mut checked,
                    &mut diagnostics,
                );
            }
        }
        checked
    });
    let mut report =
        CheckReport::from_parts(outcome.report.load_order, diagnostics, base_opts.strict)
            .with_content_ratings(ratings.iter().map(|(id, r)| (id.as_str(), *r)))
            .with_trust_levels(trust_levels.iter().map(|(id, t)| (id.as_str(), *t)));
    report.game_files = game_files;
    Ok(report)
}

/// Looks up each file in the mod's `assets/` among the game's own files (`FX-W219`). A file
/// that is new on purpose belongs in `new_assets/`, and one that replaces another mod's new file
/// is checked elsewhere (`FX-E241`).
fn check_replaced_names(
    mod_id: &str,
    mod_dir: &Path,
    game: &GameFiles,
    checked: &mut GameFilesChecked,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let assets = mod_dir.join("assets");
    for file in collect_files_sorted(&assets) {
        let Ok(relative) = file.strip_prefix(&assets) else {
            continue;
        };
        if should_exclude_relative(&Path::new("assets").join(relative)) {
            continue;
        }
        let Ok(path) = VPath::from_relative_path(relative) else {
            continue; // Reported as FX-E201.
        };
        if fablex_scene::content::is_additive(&path) {
            continue;
        }
        match game.look_up_name(&path) {
            NameMatch::Found => checked.replaced += 1,
            NameMatch::Unknown(why) => checked.not_checked.push(NotChecked {
                path: path.as_str().to_owned(),
                why,
            }),
            NameMatch::Missing {
                same_name,
                nameless,
            } => {
                let mut why =
                    "A file in assets/ is used when the game opens a file with the same path."
                        .to_owned();
                if let Some(archive) = nameless {
                    why.push_str(&format!(
                        " The check cannot look into {archive}, because this kind of archive holds no file names."
                    ));
                }
                let hint = if same_name.is_empty() {
                    "Compare the path after assets/ with the game's files.".to_owned()
                } else {
                    format!(
                        "The game has a file with this name at {}. Move yours to the same path in assets/.",
                        same_name.join(", ")
                    )
                };
                diagnostics.push(
                    Diagnostic::new(
                        ErrorCode::FxW219,
                        Severity::Warning,
                        format!("'{path}' of mod '{mod_id}' replaces nothing, because the game has no file with this path"),
                        vec![mod_id.to_owned()],
                        why,
                        format!("{hint} If the file is new on purpose, put it in new_assets/ instead."),
                    )
                    .with_location(file.display().to_string()),
                );
            }
        }
    }
}

/// The ID table FableExt would use for these mods (the newer of `_bin/fablex-ids.json`
/// and the bundled `_bin/fablex-ids.bundled.json`), if there is one.
fn load_id_table(mods_dir: &Path) -> Option<fablex_addrlib::IdTable> {
    fablex_addrlib::select_installed_table(&mods_dir.join("_bin"))
        .table()
        .map(|(t, _, _)| t.clone())
}

/// `FX-E305`: a mod with native plugins that uses IDs in an area (the first segment, such
/// as `character` in `character.apply_damage`) where the table has `field_offset` IDs, but
/// declares none of them. Such plugins usually read fields at hard-coded offsets, which
/// break on the next game patch while the address library still says the mod is fine.
#[must_use]
pub fn check_field_ids(
    mod_id: &str,
    manifest: &fablex_scene::ModManifest,
    table: &fablex_addrlib::IdTable,
    mod_dir: Option<&Path>,
) -> Vec<Diagnostic> {
    use fablex_addrlib::IdKind;
    let has_plugins = manifest
        .tiers
        .as_ref()
        .is_some_and(|t| !t.plugins.is_empty());
    if !has_plugins || manifest.requires_ids.is_empty() {
        return Vec::new();
    }
    let is_field = |id: &str| {
        table
            .ids
            .get(id)
            .is_some_and(|e| e.kind == IdKind::FieldOffset)
    };
    if manifest.requires_ids.iter().any(|id| is_field(id)) {
        return Vec::new();
    }
    let area = |id: &str| id.split('.').next().unwrap_or("").to_owned();
    let mut areas: Vec<String> = manifest
        .requires_ids
        .iter()
        .map(|id| area(id))
        .filter(|a| {
            table
                .ids
                .iter()
                .any(|(id, e)| e.kind == IdKind::FieldOffset && &area(id) == a)
        })
        .collect();
    areas.sort();
    areas.dedup();
    if areas.is_empty() {
        return Vec::new();
    }
    let examples: Vec<&str> = table
        .ids
        .iter()
        .filter(|(id, e)| e.kind == IdKind::FieldOffset && areas.contains(&area(id)))
        .map(|(id, _)| id.as_str())
        .take(4)
        .collect();
    let mut diag = Diagnostic::new(
        ErrorCode::FxE305,
        Severity::Warning,
        format!(
            "Mod '{mod_id}' has native plugins that use {} IDs but declares no field IDs",
            areas.join(", ")
        ),
        vec![mod_id.to_owned()],
        format!(
            "The ID table has field IDs for this area (for example {}). A plugin that reads \
             these fields at fixed offsets breaks when a game patch moves them, even though \
             its function IDs still resolve.",
            examples.join(", ")
        ),
        "Read fields with HostApi::resolve_field (C: host->resolve_field) and list the field \
         IDs in requires_ids. Raw offsets are unsupported."
            .to_owned(),
    );
    if let Some(dir) = mod_dir {
        diag = diag.with_location(dir.join("manifest.json").display().to_string());
    }
    vec![diag]
}

/// Validates a single mod's `assets/` and `new_assets/` trees via `fablex-formats`, emitting
/// `FX-E203` on invalid, truncated, or corrupt ForzaTech binary asset headers.
pub fn validate_mod_assets(mod_id: &str, mod_dir: &Path, diagnostics: &mut Vec<Diagnostic>) {
    for folder_name in ["assets", fablex_scene::NEW_ASSETS_DIR] {
        let root_dir = mod_dir.join(folder_name);
        if !root_dir.is_dir() {
            continue;
        }
        validate_asset_tree(mod_id, &root_dir, folder_name, diagnostics);
    }
}

/// What to do with an image or model that no game loads. `None` for other file types.
fn source_file_advice(ext: &str, file: &Path) -> Option<String> {
    const IMAGES: [&str; 9] = [
        "png", "jpg", "jpeg", "tga", "bmp", "tif", "tiff", "psd", "xcf",
    ];
    const MODELS: [&str; 7] = ["fbx", "obj", "blend", "max", "ma", "mb", "dae"];
    let is = |list: &[&str]| list.iter().any(|e| e.eq_ignore_ascii_case(ext));
    let compile = if is(&IMAGES) {
        "Save it as .dds, compile that with `fablex texture pack <file.dds>`".to_owned()
    } else if is(&MODELS) {
        "Export it as .glb, compile that with `fablex mesh build <file.glb>`".to_owned()
    } else if is(&["glb", "gltf"]) {
        format!("Compile it with `fablex mesh build {}`", file.display())
    } else {
        return None;
    };
    Some(format!(
        "{compile}, and keep the original outside the asset folders."
    ))
}

/// Why the `.dll` cannot be loaded by the 64-bit game, or `None`. Other file types are the
/// libraries of a Linux or macOS build for the mock game.
fn unloadable_plugin(file: &Path) -> Option<&'static str> {
    use std::io::Read;
    if !file.extension()?.eq_ignore_ascii_case("dll") {
        return None;
    }
    let mut head = Vec::new();
    fs::File::open(file)
        .ok()?
        .take(64 * 1024)
        .read_to_end(&mut head)
        .ok()?;
    let machine = head
        .get(0x3c..0x40)
        .filter(|_| head.starts_with(b"MZ"))
        .and_then(|b| usize::try_from(u32::from_le_bytes(b.try_into().ok()?)).ok())
        .and_then(|pe| head.get(pe..pe.checked_add(6)?))
        .filter(|h| h.starts_with(b"PE\0\0"))
        .map(|h| u16::from_le_bytes([h[4], h[5]]));
    match machine {
        Some(0x8664) => None,
        Some(0x014c) => Some("it is a 32-bit DLL, and the game is 64-bit"),
        Some(_) => Some("it was built for another processor than x64"),
        None => Some("it is not a Windows DLL"),
    }
}

fn validate_asset_tree(
    mod_id: &str,
    assets_dir: &Path,
    folder_label: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for abs_file in collect_files_sorted(assets_dir) {
        let Some(ext) = abs_file.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let loc = abs_file.display().to_string();
        if ext.eq_ignore_ascii_case("dds") {
            diagnostics.push(
                Diagnostic::new(
                    ErrorCode::FxE203,
                    Severity::Warning,
                    format!(
                        "Raw .dds texture '{}' placed under {folder_label}/ in mod '{mod_id}'",
                        abs_file.file_name().and_then(|n| n.to_str()).unwrap_or("texture.dds")
                    ),
                    vec![mod_id.to_owned()],
                    format!(
                        "ForzaTech loads compiled .swatchbin / .pb texture containers rather than raw .dds files ('{}').",
                        abs_file.display()
                    ),
                    format!(
                        "Compile it into a ForzaTech texture container with `fablex texture pack {}`.",
                        abs_file.display()
                    ),
                )
                .with_location(loc),
            );
            continue;
        }
        if let Some(advice) = source_file_advice(ext, &abs_file) {
            diagnostics.push(
                Diagnostic::new(
                    ErrorCode::FxE203,
                    Severity::Warning,
                    format!(
                        "The game cannot load '.{ext}' files: '{}' under {folder_label}/ in mod '{mod_id}'",
                        abs_file.file_name().and_then(|n| n.to_str()).unwrap_or("file")
                    ),
                    vec![mod_id.to_owned()],
                    format!(
                        "'{}' is a file for editing tools. The game reads compiled formats such as .modelbin and .swatchbin.",
                        abs_file.display()
                    ),
                    advice,
                )
                .with_location(loc),
            );
            continue;
        }
        if !FORZATECH_EXTENSIONS
            .iter()
            .any(|known| known.eq_ignore_ascii_case(ext))
        {
            continue;
        }

        // A concrete authored-base error already identifies this file. Do not reopen it.
        if ext.eq_ignore_ascii_case("bxml")
            && has_diag_for_location(diagnostics, ErrorCode::FxE203, &loc)
        {
            continue;
        }
        match inspect_file(&abs_file) {
            Ok(AssetInspection::Unknown {
                size_bytes,
                magic_hex,
            }) => {
                diagnostics.push(
                    Diagnostic::new(
                        ErrorCode::FxE203,
                        Severity::Error,
                        format!(
                            "Invalid ForzaTech asset header in '{}' (mod '{mod_id}')",
                            abs_file.file_name().and_then(|n| n.to_str()).unwrap_or("asset")
                        ),
                        vec![mod_id.to_owned()],
                        format!(
                            "Asset '{}' ({size_bytes} bytes, magic=0x{magic_hex}) does not carry a valid ForzaTech header for '.{ext}'.",
                            abs_file.display()
                        ),
                        format!(
                            "Replace the corrupt or misnamed asset under {folder_label}/ with a valid ForzaTech binary file."
                        ),
                    )
                    .with_location(loc),
                );
            }
            Ok(AssetInspection::Slt(SltInspection::EncryptedTfit { size_bytes, .. }))
                if size_bytes < 16 =>
            {
                diagnostics.push(
                    Diagnostic::new(
                        ErrorCode::FxE203,
                        Severity::Error,
                        format!("Truncated .slt asset header in mod '{mod_id}'"),
                        vec![mod_id.to_owned()],
                        format!(
                            "File '{}' is only {size_bytes} bytes (minimum 16-byte header required).",
                            abs_file.display()
                        ),
                        "Provide a valid SQLite 3 or complete TFIT .slt asset file.",
                    )
                    .with_location(loc),
                );
            }
            Ok(AssetInspection::SwatchBin(ref summary)) => {
                for finding in
                    fablex_formats::lint_texture_summary(summary, abs_file.to_str(), false)
                {
                    let sev = match finding.severity {
                        fablex_formats::TextureLintSeverity::Error => Severity::Error,
                        fablex_formats::TextureLintSeverity::Warning => Severity::Warning,
                    };
                    diagnostics.push(
                        Diagnostic::new(
                            ErrorCode::FxE203,
                            sev,
                            format!(
                                "D3D12 texture lint ({}) on '{}' in mod '{mod_id}'",
                                finding.rule,
                                abs_file
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("texture.swatchbin")
                            ),
                            vec![mod_id.to_owned()],
                            finding.message,
                            finding.fix,
                        )
                        .with_location(loc.clone()),
                    );
                }
            }
            Ok(_) => {}
            Err(err) => {
                diagnostics.push(
                    Diagnostic::new(
                        ErrorCode::FxE203,
                        Severity::Error,
                        format!(
                            "Corrupt ForzaTech asset '{}' in mod '{mod_id}'",
                            abs_file
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("asset")
                        ),
                        vec![mod_id.to_owned()],
                        format!("fablex-formats rejected '{}': {err}", abs_file.display()),
                        format!(
                            "Repair or re-export the corrupt ForzaTech asset file under {folder_label}/."
                        ),
                    )
                    .with_location(loc),
                );
            }
        }
    }
}

/// Validates `<mod_dir>/world/*.json` against `schemas/spatial_delta.schema.json` and
/// `<mod_dir>/quests/*.json` against `schemas/quest_graph.schema.json` (`FX-E240`).
pub fn validate_mod_world_and_quest_schemas(
    schemas: &SchemaSuite,
    mod_id: &str,
    mod_dir: &Path,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for (folder, kind, label) in [
        (
            fablex_scene::WORLD_DIR,
            SchemaKind::SpatialDelta,
            "schemas/spatial_delta.schema.json",
        ),
        (
            fablex_scene::QUESTS_DIR,
            SchemaKind::QuestGraph,
            "schemas/quest_graph.schema.json",
        ),
    ] {
        let dir = mod_dir.join(folder);
        if !dir.is_dir() {
            continue;
        }
        for file in collect_files_sorted(&dir) {
            if !file
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("json"))
            {
                continue;
            }
            let loc = file.display().to_string();
            if has_diag_for_location(diagnostics, ErrorCode::FxE240, &loc)
                || has_diag_for_location(diagnostics, ErrorCode::FxE241, &loc)
                || has_diag_for_location(diagnostics, ErrorCode::FxE242, &loc)
            {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&file) else {
                continue;
            };
            let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
                continue;
            };
            let errors = schemas.validate(kind, &val);
            if !errors.is_empty() {
                diagnostics.push(
                    Diagnostic::new(
                        ErrorCode::FxE240,
                        Severity::Error,
                        format!("{folder}/ file in '{mod_id}' violated {label}"),
                        vec![mod_id.to_owned()],
                        errors.join("; "),
                        format!("Update '{}' to match {label}.", file.display()),
                    )
                    .with_location(loc),
                );
            }
        }
    }
}

/// Validates a raw JSON file against `schemas/manifest.schema.json`, appending `FX-E101` only
/// if no `FX-E101` diagnostic is already recorded for `path`.
pub fn validate_manifest_json_schema(
    schemas: &SchemaSuite,
    path: &Path,
    mod_id: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let loc = path.display().to_string();
    if has_diag_for_location(diagnostics, ErrorCode::FxE101, &loc) {
        return;
    }
    let Ok(raw) = fs::read_to_string(path) else {
        return;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return;
    };
    let errors = schemas.validate(SchemaKind::Manifest, &val);
    if !errors.is_empty() {
        diagnostics.push(
            Diagnostic::new(
                ErrorCode::FxE101,
                Severity::Error,
                format!("Manifest for '{mod_id}' violated schemas/manifest.schema.json"),
                vec![mod_id.to_owned()],
                errors.join("; "),
                "Fix the manifest fields to match schemas/manifest.schema.json.",
            )
            .with_location(loc),
        );
    }
}

/// Validates a raw JSON file against `schemas/patch.schema.json`, appending `FX-E201` only
/// if no `FX-E201` / `FX-E202` diagnostic is already recorded for `path`.
pub fn validate_patch_json_schema(
    schemas: &SchemaSuite,
    path: &Path,
    mod_id: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let loc = path.display().to_string();
    if has_diag_for_location(diagnostics, ErrorCode::FxE201, &loc)
        || has_diag_for_location(diagnostics, ErrorCode::FxE202, &loc)
    {
        return;
    }
    let Ok(raw) = fs::read_to_string(path) else {
        return;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return;
    };
    let target = val.get("target").and_then(|t| t.as_str()).unwrap_or("");
    if let Some(game_path) = target
        .get(..7)
        .filter(|p| p.eq_ignore_ascii_case("assets/"))
        .and_then(|_| target.get(7..))
    {
        diagnostics.push(
            Diagnostic::new(
                ErrorCode::FxE201,
                Severity::Warning,
                format!("Patch target '{target}' starts with the mod's own assets/ folder"),
                vec![mod_id.to_owned()],
                "A target is the game's path. assets/ exists only inside a mod, so this patch \
                 would change nothing.",
                format!("Set \"target\" to \"{game_path}\"."),
            )
            .with_location(loc.clone()),
        );
    }
    let errors = schemas.validate(SchemaKind::Patch, &val);
    if !errors.is_empty() {
        diagnostics.push(
            Diagnostic::new(
                ErrorCode::FxE201,
                Severity::Error,
                format!("Patch file in '{mod_id}' violated schemas/patch.schema.json"),
                vec![mod_id.to_owned()],
                errors.join("; "),
                "Update the .patch.json file to match schemas/patch.schema.json.",
            )
            .with_location(loc),
        );
    }
}

/// Validates a raw JSON file against `schemas/load_order.schema.json`, appending `FX-E112` only
/// if no `FX-E112` diagnostic is already recorded for `path`.
pub fn validate_load_order_json_schema(
    schemas: &SchemaSuite,
    path: &Path,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let loc = path.display().to_string();
    if has_diag_for_location(diagnostics, ErrorCode::FxE112, &loc) {
        return;
    }
    let Ok(raw) = fs::read_to_string(path) else {
        return;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return;
    };
    let errors = schemas.validate(SchemaKind::LoadOrder, &val);
    if !errors.is_empty() {
        diagnostics.push(
            Diagnostic::new(
                ErrorCode::FxE112,
                Severity::Error,
                "fablex_load_order.json violated schemas/load_order.schema.json",
                Vec::<String>::new(),
                errors.join("; "),
                "Regenerate fablex_load_order.json via MO2 sync or fix its schema violations.",
            )
            .with_location(loc),
        );
    }
}

fn has_diag_for_location(diagnostics: &[Diagnostic], code: ErrorCode, loc: &str) -> bool {
    diagnostics
        .iter()
        .any(|d| d.code == code && d.location.as_deref() == Some(loc))
}

/// Collects all `patches/*.patch.json` and `manifest.tiers.patches` paths in deterministic order.
pub fn collect_mod_patch_files(mod_dir: &Path, manifest: &ModManifest) -> Vec<PathBuf> {
    let mut set = BTreeSet::new();
    let patches_dir = mod_dir.join("patches");
    if patches_dir.is_dir() {
        for p in collect_files_sorted(&patches_dir) {
            if p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".patch.json"))
            {
                set.insert(p);
            }
        }
    }
    if let Some(ref tiers) = manifest.tiers {
        for rel in &tiers.patches {
            set.insert(mod_dir.join(rel.as_str()));
        }
    }
    set.into_iter().collect()
}

/// Collects all regular files recursively under `root` in deterministic lexicographical order.
pub fn collect_files_sorted(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            // Links and junctions are skipped, never followed: they could point outside
            // the mod, or loop back to a parent folder.
            let Ok(ft) = entry.file_type() else { continue };
            let p = entry.path();
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

/// Files a packaged, locked, or `fablex dev`-deployed mod leaves out: build output, editor files,
/// runtime state, and archives.
pub(crate) fn should_exclude_relative(rel: &Path) -> bool {
    // Editor and build folders, and coding-assistant notes, that `fablex new` creates at the
    // top of a mod.
    if let Some(first) = rel.components().next() {
        let first = first.as_os_str().to_string_lossy();
        // A local SDK dependency embeds its absolute path in the root manifest.
        // Keep identically named files inside runtime data directories.
        if ["Cargo.toml", "Cargo.lock", ".cargo", "CMakeLists.txt"]
            .iter()
            .any(|name| first.eq_ignore_ascii_case(name))
        {
            return true;
        }
        if matches!(
            first.as_ref(),
            ".fablex"
                | crate::mod_library::INSTALL_MARKER_FILE
                | ".vscode"
                | ".github"
                | ".gitignore"
                | ".luarc.json"
                | "build"
                | "src"
                | "include"
                | "tests"
                | "fomod.toml"
                | "AGENTS.md"
                | "CLAUDE.md"
        ) {
            return true;
        }
    }
    for comp in rel.components() {
        let name = comp.as_os_str().to_string_lossy();
        if matches!(
            name.as_ref(),
            ".git" | "target" | "node_modules" | "__pycache__" | "_runtime" | "_config" | "_bin"
        ) {
            return true;
        }
    }
    let Some(file_name) = rel.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if matches!(
        file_name,
        ".DS_Store" | "Thumbs.db" | "fablex_load_order.json"
    ) {
        return true;
    }
    let lower = file_name.to_ascii_lowercase();
    lower.ends_with(".tmp")
        || lower.ends_with(".bak")
        || lower.ends_with(".swp")
        || lower.ends_with(".zip")
        || lower.ends_with(".zip.part")
}

pub(crate) fn print_human_report(report: &CheckReport) {
    if report.load_order.is_empty() {
        println!("Load order: (none)");
        if report.diagnostics.is_empty() {
            println!("No mods found: pass a mod folder (with manifest.json) or a folder of mods.");
        }
    } else {
        println!("Load order: {}", report.load_order.join(" -> "));
    }
    if !report.trust_levels.is_empty() {
        let levels: Vec<String> = report
            .trust_levels
            .iter()
            .map(|(id, level)| format!("{id}: {}", level.display_label()))
            .collect();
        println!("Trust levels: {}", levels.join(", "));
    }
    let mature = report.mature_mods();
    if !mature.is_empty() {
        // Information only: FableExt makes no decision from a mod's content rating.
        println!("Content rating mature: {}", mature.join(", "));
    }

    for diag in &report.diagnostics {
        println!("{diag}");
        println!("  why: {}", diag.why);
        println!("  fix: {}", diag.how_to_fix);
        println!("  more: fablex explain {}", diag.code.as_str());
    }

    if let Some(game) = &report.game_files {
        let found = if game.found.is_empty() {
            "none".to_owned()
        } else {
            game.found.join(", ")
        };
        println!("Game files compared with patches: {found}");
        println!(
            "Files in assets/ that replace a game file: {}",
            game.replaced
        );
        let mut by_reason: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for skipped in &game.not_checked {
            by_reason
                .entry(&skipped.why)
                .or_default()
                .push(&skipped.path);
        }
        for (why, paths) in by_reason {
            println!("Not compared ({why}): {}", paths.join(", "));
        }
    }

    println!(
        "Summary: ok={} | errors={} warnings={} info={}",
        report.ok, report.summary.errors, report.summary.warnings, report.summary.info
    );
}

/// Validates `<mod_dir>/config.ui.toml` (if present): syntax, `schemas/config_ui.schema.json`,
/// and internal consistency emit `FX-E113`; disagreement with `config.defaults.toml` emits
/// `FX-E114` (one diagnostic per offending setting).
pub fn validate_config_ui(
    schemas: &SchemaSuite,
    mod_id: &str,
    mod_dir: &Path,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let path = mod_dir.join(fablex_sdk::CONFIG_UI_FILE_NAME);
    if matches!(path.try_exists(), Ok(false)) {
        // Lua and native mods can ship defaults without exposing a settings menu.
        let defaults = mod_dir.join("config.defaults.toml");
        if !matches!(defaults.try_exists(), Ok(false)) {
            if let Err(error) = fablex_sdk::ConfigUiDocument::load_defaults(mod_dir) {
                diagnostics.push(
                    Diagnostic::new(
                        ErrorCode::FxE114,
                        Severity::Error,
                        format!("Invalid config.defaults.toml for '{mod_id}'"),
                        vec![mod_id.to_owned()],
                        error.to_string(),
                        "Fix config.defaults.toml or remove it if the mod has no defaults.",
                    )
                    .with_location(defaults.display().to_string()),
                );
            }
        }
        return;
    }
    let loc = path.display().to_string();
    let e113 = |why: String, fix: &str| {
        Diagnostic::new(
            ErrorCode::FxE113,
            Severity::Error,
            format!("Settings description for '{mod_id}' is invalid"),
            vec![mod_id.to_owned()],
            why,
            fix,
        )
        .with_location(loc.clone())
    };
    let fix = "Fix config.ui.toml to match schemas/config_ui.schema.json.";

    let raw = match fablex_sdk::ConfigUiDocument::load_source(mod_dir) {
        Ok(Some(raw)) => raw,
        Ok(None) => return,
        Err(error) => {
            diagnostics.push(e113(error.to_string(), fix));
            return;
        }
    };
    let json = match toml::from_str::<toml::Value>(&raw)
        .map_err(|e| e.to_string())
        .and_then(|v| serde_json::to_value(v).map_err(|e| e.to_string()))
    {
        Ok(v) => v,
        Err(e) => {
            diagnostics.push(e113(format!("TOML parse error: {e}"), fix));
            return;
        }
    };
    let errors = schemas.validate(SchemaKind::ConfigUi, &json);
    if !errors.is_empty() {
        // The schema can only say that a setting matches none of its types. The parser names the
        // line and the wrong word, so its message goes first when it has one.
        let why = match fablex_sdk::ConfigUiDocument::from_toml_str(&raw) {
            Err(e) => e.to_string(),
            Ok(_) => errors.join("; "),
        };
        diagnostics.push(e113(why, fix));
        return;
    }
    let doc = match fablex_sdk::ConfigUiDocument::from_toml_str(&raw) {
        Ok(d) => d,
        Err(e) => {
            diagnostics.push(e113(e.to_string(), fix));
            return;
        }
    };
    let structural = doc.validate_structure();
    if !structural.is_empty() {
        let why = structural
            .iter()
            .map(|i| format!("{}: {}", i.location, i.message))
            .collect::<Vec<_>>()
            .join("; ");
        diagnostics.push(e113(why, "Make ids and keys unique and bounds consistent."));
        return;
    }

    let defaults = match fablex_sdk::ConfigUiDocument::load_defaults(mod_dir) {
        Ok(d) => d,
        Err(e) => {
            diagnostics.push(
                Diagnostic::new(
                    ErrorCode::FxE114,
                    Severity::Error,
                    format!("Settings for '{mod_id}' cannot be checked against config.defaults.toml"),
                    vec![mod_id.to_owned()],
                    e.to_string(),
                    "Ship a valid config.defaults.toml containing every key declared in config.ui.toml.",
                )
                .with_location(loc),
            );
            return;
        }
    };
    for issue in doc.validate_against_defaults(&defaults) {
        diagnostics.push(
            Diagnostic::new(
                ErrorCode::FxE114,
                Severity::Error,
                format!(
                    "Setting '{}' in '{mod_id}' disagrees with config.defaults.toml",
                    issue.location
                ),
                vec![mod_id.to_owned()],
                issue.message,
                "Align the setting's key, type, bounds, or options with config.defaults.toml.",
            )
            .with_location(loc.clone()),
        );
    }
}

/// A mod's default key bindings: manifest `keybinds`, and `keybind` settings in
/// `config.ui.toml` with their `config.defaults.toml` value. Unparseable keys are skipped
/// (the schema checks report those).
pub fn mod_default_key_uses(
    mod_id: &str,
    manifest: &ModManifest,
    mod_dir: Option<&Path>,
) -> Vec<fablex_bridge_api::KeyUse> {
    use fablex_bridge_api::{KeyChord, KeyUse};
    let mut out = Vec::new();
    for kb in &manifest.keybinds {
        if let Ok(chord) = KeyChord::parse(&kb.default_key) {
            out.push(KeyUse {
                owner: mod_id.to_owned(),
                action: kb.id.clone(),
                chord: KeyChord {
                    key: chord.key,
                    modifiers: chord.modifiers | kb.modifiers,
                },
            });
        }
    }
    let Some(dir) = mod_dir else {
        return out;
    };
    let path = dir.join(fablex_sdk::CONFIG_UI_FILE_NAME);
    let Ok(raw) = fs::read_to_string(&path) else {
        return out;
    };
    let (Ok(doc), Ok(defaults)) = (
        fablex_sdk::ConfigUiDocument::from_toml_str(&raw),
        fablex_sdk::ConfigUiDocument::load_defaults(dir),
    ) else {
        return out;
    };
    let Some(defaults) = defaults.as_object() else {
        return out;
    };
    for setting in doc.settings() {
        if !matches!(setting.kind, fablex_sdk::SettingKind::Keybind) {
            continue;
        }
        let Some(value) = fablex_sdk::get_dotted(defaults, &setting.key) else {
            continue;
        };
        let Some(key) = value.get("key").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let mods: fablex_sdk::Modifiers = value
            .get("modifiers")
            .cloned()
            .and_then(|m| serde_json::from_value(m).ok())
            .unwrap_or_default();
        if let Ok(chord) = KeyChord::parse(key) {
            out.push(KeyUse {
                owner: mod_id.to_owned(),
                action: setting.key.clone(),
                chord: KeyChord {
                    key: chord.key,
                    modifiers: chord.modifiers | mods,
                },
            });
        }
    }
    out
}

/// One `FX-E115` warning per key chord bound more than once.
#[must_use]
pub fn keybind_conflict_diagnostics(uses: &[fablex_bridge_api::KeyUse]) -> Vec<Diagnostic> {
    fablex_bridge_api::keybind_conflicts(uses)
        .into_iter()
        .map(|group| {
            let chord = group[0].chord;
            let users: Vec<String> = group
                .iter()
                .map(|u| {
                    if u.owner == "fablex" {
                        format!("FableExt ({})", u.action)
                    } else {
                        format!("{} ({})", u.owner, u.action)
                    }
                })
                .collect();
            let mut mods: Vec<String> = group
                .iter()
                .filter(|u| u.owner != "fablex")
                .map(|u| u.owner.clone())
                .collect();
            mods.dedup();
            Diagnostic::new(
                ErrorCode::FxE115,
                Severity::Warning,
                format!("{chord} is bound by default by more than one action"),
                mods,
                format!("{chord} is the default key for: {}", users.join(", ")),
                "Rebind one of them in the mod settings menu (F10), or change the mod's default key.",
            )
        })
        .collect()
}

/// Inspects native plugin DLLs in a mod for missing DLL dependencies (`FX-E406`) and
/// dynamic Visual C++ runtime linkage (`FX-W406`, `#280`).
pub(crate) fn check_native_plugin_dll_deps(
    mod_id: &str,
    mod_dir: &Path,
    manifest: &ModManifest,
    game_dir: Option<&Path>,
) -> Vec<Diagnostic> {
    let mut dll_paths: BTreeSet<PathBuf> = BTreeSet::new();
    if let Some(ref tiers) = manifest.tiers {
        for rel in &tiers.plugins {
            let p = mod_dir.join(rel.as_str());
            if p.is_file() {
                dll_paths.insert(p);
            }
        }
    }
    let extra: Vec<&Path> = game_dir.into_iter().collect();
    let mut out = Vec::new();
    for dll_path in dll_paths {
        if let Some(reason) = unloadable_plugin(&dll_path) {
            let name = dll_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("plugin.dll");
            out.push(
                Diagnostic::new(
                    ErrorCode::FxE406,
                    Severity::Error,
                    format!("Native plugin '{name}' in mod '{mod_id}' cannot be loaded"),
                    vec![mod_id.to_owned()],
                    format!("'{}' cannot be loaded: {reason}.", dll_path.display()),
                    "Build the plugin for 64-bit Windows (x86_64-pc-windows-msvc, or x64 in Visual Studio) and copy that DLL to the declared path.",
                )
                .with_location(dll_path.display().to_string()),
            );
            continue;
        }
        let rep = fablex_scene::dll_deps::check_plugin_dependencies(&dll_path, &extra);
        if !rep.parsed {
            continue;
        }
        let loc = dll_path.display().to_string();
        for miss in &rep.missing {
            let fix = match miss.hint {
                Some(h) => format!(
                    "Ship '{}' beside '{}' in the mod's plugins/ folder, or follow: {h}",
                    miss.name,
                    dll_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("plugin.dll")
                ),
                None => format!(
                    "Ship '{}' beside '{}' in the mod's plugins/ folder (or link it statically).",
                    miss.name,
                    dll_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("plugin.dll")
                ),
            };
            let why = match miss.hint {
                Some(h) => format!(
                    "Plugin '{}' imports '{}', which was not found in the plugin folder, game folder, or Windows system directories ({h}).",
                    dll_path.display(),
                    miss.name
                ),
                None => format!(
                    "Plugin '{}' imports '{}', which was not found in the plugin folder, game folder, or Windows system directories.",
                    dll_path.display(),
                    miss.name
                ),
            };
            out.push(
                Diagnostic::new(
                    ErrorCode::FxE406,
                    Severity::Error,
                    format!(
                        "Native plugin in mod '{mod_id}' is missing DLL dependency '{}'",
                        miss.name
                    ),
                    vec![mod_id.to_owned()],
                    why,
                    fix,
                )
                .with_location(loc.clone()),
            );
        }
        if !rep.dynamic_vc_runtime.is_empty() {
            let list = rep.dynamic_vc_runtime.join(", ");
            out.push(
                Diagnostic::new(
                    ErrorCode::FxW406,
                    Severity::Warning,
                    format!(
                        "Native plugin in mod '{mod_id}' links the Visual C++ runtime dynamically ({list})"
                    ),
                    vec![mod_id.to_owned()],
                    format!(
                        "Plugin '{}' imports {list}; players without the matching Visual C++ Redistributable installed will fail to load this plugin with Windows error 126.",
                        dll_path.display()
                    ),
                    "Link the CRT statically: use `/MT` (`CMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded`) for C++ plugins or `-C target-feature=+crt-static` for Rust plugins.",
                )
                .with_location(loc),
            );
        }
    }
    out
}

#[cfg(test)]
mod field_id_tests {
    use super::*;

    fn manifest(plugins: bool, ids: &[&str]) -> fablex_scene::ModManifest {
        let mut v = serde_json::json!({
            "schema_version": 1,
            "mod_id": "mm",
            "name": "mm",
            "version": "1.0.0",
            "abi_version": "0.3",
            "requires_ids": ids,
        });
        if plugins {
            v["tiers"] = serde_json::json!({ "plugins": ["plugins/m.dll"] });
        }
        fablex_scene::ModManifest::from_json_value(v, Some("mm"), None).unwrap()
    }

    #[test]
    fn warns_only_for_native_plugins_without_field_ids_in_a_field_area() {
        let table = fablex_addrlib::MockWorld::table();
        let warn = check_field_ids(
            "m",
            &manifest(true, &["character.apply_damage"]),
            &table,
            None,
        );
        assert_eq!(warn.len(), 1);
        assert_eq!(warn[0].code, ErrorCode::FxE305);
        assert!(warn[0].to_string().contains("character"), "{}", warn[0]);
        // Declaring a field ID, being Lua-only, or using an area without fields is fine.
        for m in [
            manifest(true, &["character.apply_damage", "character.health"]),
            manifest(false, &["character.apply_damage"]),
            manifest(true, &["world.player_singleton"]),
        ] {
            assert!(check_field_ids("m", &m, &table, None).is_empty());
        }
    }

    #[test]
    fn pipeline_override_collisions_warn_with_fx_w250_and_honor_pinned_winner() {
        let tmp = tempfile::tempdir().unwrap();
        let mods_dir = tmp.path();
        for id in ["alpha_shop", "beta_shop"] {
            let dir = mods_dir.join(id);
            fs::create_dir_all(&dir).unwrap();
            let mf = serde_json::json!({
                "schema_version": 1,
                "mod_id": id,
                "name": id,
                "version": "1.0.0",
                "abi_version": "0.3",
                "pipeline_overrides": ["economy.price"],
            });
            fs::write(
                dir.join("manifest.json"),
                serde_json::to_string_pretty(&mf).unwrap(),
            )
            .unwrap();
        }

        // Without [pipelines.winners]: one FX-W250 warning naming both mods.
        let report = run_check_pipeline(mods_dir, None, None, false).unwrap();
        let w250: Vec<_> = report
            .diagnostics
            .iter()
            .filter(|d| d.code == ErrorCode::FxW250)
            .collect();
        assert_eq!(
            w250.len(),
            1,
            "expected one FX-W250, got {:?}",
            report.diagnostics
        );
        assert_eq!(w250[0].severity, Severity::Warning);
        assert!(w250[0].mods.contains(&"alpha_shop".to_owned()));
        assert!(w250[0].mods.contains(&"beta_shop".to_owned()));

        // Pin alpha_shop under [pipelines.winners] in _config/fablex.toml -> FX-I251 info.
        let cfg_dir = mods_dir.join("_config");
        fs::create_dir_all(&cfg_dir).unwrap();
        fs::write(
            cfg_dir.join("fablex.toml"),
            "[pipelines.winners]\n\"economy.price\" = \"alpha_shop\"\n",
        )
        .unwrap();
        let pinned = run_check_pipeline(mods_dir, None, None, false).unwrap();
        assert!(
            pinned
                .diagnostics
                .iter()
                .all(|d| d.code != ErrorCode::FxW250),
            "pinned winner must clear FX-W250: {:?}",
            pinned.diagnostics
        );
        let i251: Vec<_> = pinned
            .diagnostics
            .iter()
            .filter(|d| d.code == ErrorCode::FxI251)
            .collect();
        assert_eq!(i251.len(), 1);
        assert!(i251[0].what.contains("alpha_shop"));
    }

    #[test]
    fn set_if_default_requires_patch_capability_in_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let mods_dir = tmp.path();
        let dir = mods_dir.join("weak_mod");
        fs::create_dir_all(dir.join("patches")).unwrap();
        fs::write(
            dir.join("patches/default.patch.json"),
            serde_json::to_string_pretty(&serde_json::json!({
                "schema_version": 1,
                "target": "Media/Data/Weapons.bxml",
                "operations": [
                    {
                        "op": "set_if_default",
                        "path": "Weapons/Weapon[@id='iron']/@damage",
                        "value": 30
                    }
                ]
            }))
            .unwrap(),
        )
        .unwrap();

        // Missing `patch.set_if_default` in required_capabilities -> fails check with one FX-E111 error.
        fs::write(
            dir.join("manifest.json"),
            serde_json::to_string_pretty(&serde_json::json!({
                "schema_version": 1,
                "mod_id": "weak_mod",
                "name": "Weak Mod",
                "version": "1.0.0",
                "abi_version": "0.3"
            }))
            .unwrap(),
        )
        .unwrap();
        let fail_report = run_check_pipeline(mods_dir, None, None, false).unwrap();
        assert!(!fail_report.ok);
        let missing_cap: Vec<_> = fail_report
            .diagnostics
            .iter()
            .filter(|d| d.code == ErrorCode::FxE111 && d.what.contains("patch.set_if_default"))
            .collect();
        assert_eq!(missing_cap.len(), 1, "{:?}", fail_report.diagnostics);

        // Declaring `patch.set_if_default` passes cleanly.
        fs::write(
            dir.join("manifest.json"),
            serde_json::to_string_pretty(&serde_json::json!({
                "schema_version": 1,
                "mod_id": "weak_mod",
                "name": "Weak Mod",
                "version": "1.0.0",
                "abi_version": "0.3",
                "required_capabilities": ["patch.set_if_default"]
            }))
            .unwrap(),
        )
        .unwrap();
        let ok_report = run_check_pipeline(mods_dir, None, None, false).unwrap();
        assert!(ok_report.ok, "{:?}", ok_report.diagnostics);
    }

    #[test]
    fn issue280_check_reports_missing_dll_and_dynamic_vc_runtime() {
        let tmp = tempfile::tempdir().unwrap();
        let mods_dir = tmp.path();
        let mod_dir = mods_dir.join("native_dep_mod");
        let plugins_dir = mod_dir.join("plugins");
        fs::create_dir_all(&plugins_dir).unwrap();
        fs::write(
            mod_dir.join("manifest.json"),
            serde_json::to_string_pretty(&serde_json::json!({
                "schema_version": 1,
                "mod_id": "native_dep_mod",
                "name": "Native Dep Mod",
                "version": "1.0.0",
                "abi_version": "0.3",
                "tiers": {
                    "plugins": ["plugins/native_dep_mod.dll"]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        // 1. Missing helper DLL + dynamic VCRUNTIME140.dll -> FX-E406 error + FX-W406 warning.
        fs::write(
            plugins_dir.join("native_dep_mod.dll"),
            fablex_scene::dll_deps::build_synthetic_pe64_with_imports(&[
                "KERNEL32.dll",
                "custom_missing_helper.dll",
                "VCRUNTIME140.dll",
            ]),
        )
        .unwrap();
        let report = run_check_pipeline(mods_dir, None, None, false).unwrap();
        assert!(!report.ok);
        assert!(
            report.diagnostics.iter().any(
                |d| d.code == ErrorCode::FxE406 && d.what.contains("custom_missing_helper.dll")
            ),
            "expected FX-E406 naming custom_missing_helper.dll, got {:?}",
            report.diagnostics
        );
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.code == ErrorCode::FxW406 && d.what.contains("VCRUNTIME140.dll")),
            "expected FX-W406 warning for VCRUNTIME140.dll, got {:?}",
            report.diagnostics
        );

        // 2. Placing the helper DLL beside the plugin clears its FX-E406 error.
        fs::write(plugins_dir.join("custom_missing_helper.dll"), b"helper").unwrap();
        let report2 = run_check_pipeline(mods_dir, None, None, false).unwrap();
        assert!(
            !report2.diagnostics.iter().any(
                |d| d.code == ErrorCode::FxE406 && d.what.contains("custom_missing_helper.dll")
            ),
            "helper beside plugin should satisfy check: {:?}",
            report2.diagnostics
        );

        // 3. System-only DLLs report zero errors and zero FX-W406 warnings.
        fs::write(
            plugins_dir.join("native_dep_mod.dll"),
            fablex_scene::dll_deps::build_synthetic_pe64_with_imports(&[
                "KERNEL32.dll",
                "api-ms-win-crt-runtime-l1-1-0.dll",
            ]),
        )
        .unwrap();
        let report3 = run_check_pipeline(mods_dir, None, None, false).unwrap();
        assert!(report3.ok, "{:?}", report3.diagnostics);
        assert!(
            !report3
                .diagnostics
                .iter()
                .any(|d| d.code == ErrorCode::FxW406),
            "system-only plugin should not warn: {:?}",
            report3.diagnostics
        );
    }
}
