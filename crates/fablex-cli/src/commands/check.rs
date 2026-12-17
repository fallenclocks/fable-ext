//! `fablex check` — validates manifests, load order, `.patch.json`, Lua 5.4 syntax,
//! ForzaTech binary asset headers, and mesh lint (`FX-E101`–`FX-E401`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use fablex_bridge_api::VPath;
use fablex_scene::{
    check_mods_dir, CheckReport, DataDocument, Diagnostic, ErrorCode, ModManifest, PatchDocument,
    SceneCheckOptions, Severity,
};
use forzatech_formats::{inspect_file, AssetInspection, BxmlDocument, SltInspection};

use crate::bxml_adapter::bxml_to_data_document;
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
    let report = run_check_pipeline_with(
        &args.mods_dir,
        args.load_order.as_deref(),
        args.game_build.as_deref(),
        args.strict,
        capabilities,
    )?;

    if args.json {
        let json_out = serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize check report JSON: {e}"))?;
        println!("{json_out}");
    } else {
        print_human_report(&report);
    }

    Ok(report.ok)
}

/// Reads `[pipelines.winners]` from `<mods_dir>/_config/fablex.toml` if present.
fn load_pipeline_winners(mods_dir: &Path) -> BTreeMap<String, String> {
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
    let schemas = SchemaSuite::compile()?;

    let mut base_opts = SceneCheckOptions {
        load_order_path: load_order_path.map(Path::to_path_buf),
        game_build: game_build.map(str::to_owned),
        available_domains: None,
        available_capabilities: capabilities,
        base_documents: BTreeMap::new(),
        strict,
        excluded_mods: Default::default(),
        known_base_items: None,
        pipeline_winners: load_pipeline_winners(mods_dir),
    };

    let initial_outcome = check_mods_dir(mods_dir, &base_opts);

    // If an earlier mod in load order supplies a valid .bxml asset under assets/ and a later mod
    // patches that same VPath, decode the .bxml into base_documents so PatchEngine checks concrete
    // selector matches (FX-E214 / FX-E215 / FX-E202) as well.
    let base_documents = collect_preceding_bxml_bases(&initial_outcome);
    let outcome = if base_documents.is_empty() {
        initial_outcome
    } else {
        base_opts.base_documents = base_documents;
        check_mods_dir(mods_dir, &base_opts)
    };

    let mut diagnostics = outcome.report.diagnostics;

    // 1. Strict JSON Schema parity validation on load_order, manifests, and patches.
    let effective_lo = load_order_path.map(Path::to_path_buf).or_else(|| {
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

            // 2. Tier 2 Lua 5.4 syntax checks (FX-E401).
            diagnostics.extend(fablex_script::check_mod_scripts(
                &resolved.mod_id,
                mod_dir,
                &resolved.manifest,
            ));

            // 3. Tier 1 ForzaTech binary asset header validation (FX-E203).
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

    // 5. Asset paths that differ only by letter case (FX-E233).
    diagnostics.extend(crate::mesh::lint::case_only_path_collisions(
        &shipped_assets,
        &[],
    ));

    // 6. Character data: tags, body packages, rules, exclusion list (FX-E6xx).
    let (_, character_diags) = load_character_data(mods_dir, &outcome.resolved_mods);
    diagnostics.extend(character_diags);

    let ratings = outcome.report.content_ratings;
    Ok(
        CheckReport::from_parts(outcome.report.load_order, diagnostics, strict)
            .with_content_ratings(ratings.iter().map(|(id, r)| (id.as_str(), *r))),
    )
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

fn collect_preceding_bxml_bases(
    outcome: &fablex_scene::SceneCheckOutcome,
) -> BTreeMap<VPath, DataDocument> {
    let mut mod_index: BTreeMap<&str, usize> = BTreeMap::new();
    for (idx, m) in outcome.resolved_mods.iter().enumerate() {
        mod_index.insert(m.mod_id.as_str(), idx);
    }

    let mut earliest_patcher: BTreeMap<VPath, usize> = BTreeMap::new();
    for resolved in &outcome.resolved_mods {
        let Some(ref mod_dir) = resolved.mod_dir else {
            continue;
        };
        let Some(&idx) = mod_index.get(resolved.mod_id.as_str()) else {
            continue;
        };
        for pfile in collect_mod_patch_files(mod_dir, &resolved.manifest) {
            if let Ok(doc) = PatchDocument::from_file(&pfile, &resolved.mod_id) {
                earliest_patcher
                    .entry(doc.target)
                    .and_modify(|cur| *cur = (*cur).min(idx))
                    .or_insert(idx);
            }
        }
    }

    let mut bases = BTreeMap::new();
    for (target_vpath, patch_idx) in earliest_patcher {
        if !target_vpath
            .as_str()
            .to_ascii_lowercase()
            .ends_with(".bxml")
        {
            continue;
        }
        let layers = outcome.vfs.layers_for(&target_vpath);
        let preceding = layers.iter().rev().find(|layer| {
            mod_index
                .get(layer.mod_id.as_str())
                .is_some_and(|&layer_idx| layer_idx < patch_idx)
        });
        if let Some(layer) = preceding {
            if let fablex_bridge_api::OverrideSource::FilePath(ref path) = layer.source {
                if let Ok(bytes) = fs::read(path) {
                    if let Ok(bxml_doc) = BxmlDocument::from_bytes(&bytes) {
                        if let Ok(data_doc) = bxml_to_data_document(&bxml_doc) {
                            bases.insert(target_vpath, data_doc);
                        }
                    }
                }
            }
        }
    }
    bases
}

/// Validates a single mod's `assets/` tree via `forzatech-formats`, emitting `FX-E203` on
/// invalid, truncated, or corrupt ForzaTech binary asset headers.
pub fn validate_mod_assets(mod_id: &str, mod_dir: &Path, diagnostics: &mut Vec<Diagnostic>) {
    let assets_dir = mod_dir.join("assets");
    if !assets_dir.is_dir() {
        return;
    }

    for abs_file in collect_files_sorted(&assets_dir) {
        let Some(ext) = abs_file.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !FORZATECH_EXTENSIONS
            .iter()
            .any(|known| known.eq_ignore_ascii_case(ext))
        {
            continue;
        }

        let loc = abs_file.display().to_string();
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
                        "Replace the corrupt or misnamed asset under assets/ with a valid ForzaTech binary file.",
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
                        format!("forzatech-formats rejected '{}': {err}", abs_file.display()),
                        "Repair or re-export the corrupt ForzaTech asset file under assets/.",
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

pub(crate) fn print_human_report(report: &CheckReport) {
    if report.load_order.is_empty() {
        println!("Load order: (none)");
    } else {
        println!("Load order: {}", report.load_order.join(" -> "));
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
    if !path.is_file() {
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

    let Ok(raw) = fs::read_to_string(&path) else {
        diagnostics.push(e113("file is not readable UTF-8 text".to_owned(), fix));
        return;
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
        diagnostics.push(e113(errors.join("; "), fix));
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

#[cfg(test)]
mod field_id_tests {
    use super::*;

    fn manifest(plugins: bool, ids: &[&str]) -> fablex_scene::ModManifest {
        let mut v = serde_json::json!({
            "schema_version": 1,
            "mod_id": "mm",
            "name": "mm",
            "version": "1.0.0",
            "abi_version": "0.2",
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
                "abi_version": "0.2",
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
                "abi_version": "0.2"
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
                "abi_version": "0.2",
                "required_capabilities": ["patch.set_if_default"]
            }))
            .unwrap(),
        )
        .unwrap();
        let ok_report = run_check_pipeline(mods_dir, None, None, false).unwrap();
        assert!(ok_report.ok, "{:?}", ok_report.diagnostics);
    }
}
