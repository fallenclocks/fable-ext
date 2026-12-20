//! `fablex pack` — runs strict preflight validation on a single mod directory and
//! packages a clean Nexus/MO2-ready `.zip` archive (optionally with FOMOD XML metadata).

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use fablex_bridge_api::{OverrideSource, VPath};
use fablex_scene::{
    Diagnostic, ModManifest, ModPatch, PatchDocument, PatchEngine, Severity, VfsRegistry,
};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::cli::PackArgs;
use crate::commands::check::{
    collect_files_sorted, collect_mod_patch_files, validate_manifest_json_schema,
    validate_mod_assets, validate_mod_world_and_quest_schemas, validate_patch_json_schema,
};
use crate::schemas::SchemaSuite;

/// Executes `fablex pack <mod_dir> [--out <zip_path>] [--fomod]`.
pub fn execute(args: &PackArgs) -> Result<(), String> {
    let mod_dir = &args.mod_dir;
    if !mod_dir.is_dir() {
        return Err(format!(
            "mod directory '{}' does not exist or is not a directory",
            mod_dir.display()
        ));
    }

    let (manifest, diagnostics) = run_single_mod_preflight(mod_dir)?;
    let errors: Vec<&Diagnostic> = diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    if !errors.is_empty() {
        let formatted: Vec<String> = errors
            .iter()
            .map(|d| format!("{d}\n  why: {}\n  fix: {}", d.why, d.how_to_fix))
            .collect();
        return Err(format!(
            "preflight check failed for '{}' ({} error(s)); aborting without creating ZIP:\n{}",
            mod_dir.display(),
            errors.len(),
            formatted.join("\n")
        ));
    }

    let out_zip = args
        .out
        .clone()
        .unwrap_or_else(|| PathBuf::from(format!("{}.zip", manifest.mod_id)));

    if let Some(parent) = out_zip.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create '{}': {e}", parent.display()))?;
        }
    }

    let abs_out = fs::canonicalize(&out_zip).ok();
    let files = collect_package_files(mod_dir, abs_out.as_deref())?;

    // Write into an adjacent temporary file and rename atomically so a mid-write I/O error
    // never leaves a partial archive at `out_zip`.
    let tmp_zip = out_zip.with_extension("zip.part");
    let write_res = write_mod_zip(&tmp_zip, mod_dir, &manifest, &files, args.fomod);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_zip);
        return Err(err);
    }

    if out_zip.exists() {
        let _ = fs::remove_file(&out_zip);
    }
    fs::rename(&tmp_zip, &out_zip).map_err(|e| {
        let _ = fs::remove_file(&tmp_zip);
        format!("failed to finalize archive '{}': {e}", out_zip.display())
    })?;

    println!(
        "Packed '{}' ({} file(s){}) -> {}",
        manifest.mod_id,
        files.len(),
        if args.fomod { " + FOMOD" } else { "" },
        out_zip.display()
    );
    Ok(())
}

fn run_single_mod_preflight(mod_dir: &Path) -> Result<(ModManifest, Vec<Diagnostic>), String> {
    let schemas = SchemaSuite::compile()?;
    let mf_path = mod_dir.join("manifest.json");
    let fallback_id = mod_dir.file_name().and_then(|n| n.to_str());

    let manifest = ModManifest::from_file(&mf_path, fallback_id).map_err(|d| {
        format!(
            "preflight check failed for manifest '{}':\n{d}\n  why: {}\n  fix: {}",
            mf_path.display(),
            d.why,
            d.how_to_fix
        )
    })?;

    let mut diagnostics = Vec::new();
    validate_manifest_json_schema(&schemas, &mf_path, &manifest.mod_id, &mut diagnostics);

    if manifest.has_native_plugins() {
        let abi_issue = match manifest.parsed_abi_version() {
            None => Some((
                format!(
                    "Native mod '{}' is missing required abi_version",
                    manifest.mod_id
                ),
                format!(
                    "Mod '{}' ships native plugin DLLs but omits abi_version (host supports {}.{}..={}.{}).",
                    manifest.mod_id,
                    fablex_abi::FABLEX_ABI_MIN_MAJOR,
                    fablex_abi::FABLEX_ABI_MIN_MINOR,
                    fablex_abi::FABLEX_ABI_MAJOR,
                    fablex_abi::FABLEX_ABI_MINOR
                ),
                format!(
                    "Update mod '{}' to declare abi_version \"{}.{}\".",
                    manifest.mod_id,
                    fablex_abi::FABLEX_ABI_MAJOR,
                    fablex_abi::FABLEX_ABI_MINOR
                ),
            )),
            Some(Ok(abi)) => match abi.compatibility_with_host() {
                fablex_abi::AbiCompatibility::Compatible => None,
                fablex_abi::AbiCompatibility::PluginTooOld => Some((
                    format!(
                        "Native mod '{}' targets an older FableExt ABI version '{abi}'",
                        manifest.mod_id
                    ),
                    format!(
                        "Host FableExt ABI supports {}.{}..={}.{}, and mod targets older '{abi}'.",
                        fablex_abi::FABLEX_ABI_MIN_MAJOR,
                        fablex_abi::FABLEX_ABI_MIN_MINOR,
                        fablex_abi::FABLEX_ABI_MAJOR,
                        fablex_abi::FABLEX_ABI_MINOR
                    ),
                    format!(
                        "Update mod '{}' to target ABI {}.{}.",
                        manifest.mod_id,
                        fablex_abi::FABLEX_ABI_MAJOR,
                        fablex_abi::FABLEX_ABI_MINOR
                    ),
                )),
                fablex_abi::AbiCompatibility::HostTooOld => Some((
                    format!(
                        "Native mod '{}' targets a newer FableExt ABI version '{abi}'",
                        manifest.mod_id
                    ),
                    format!(
                        "Host FableExt ABI supports {}.{}..={}.{}, which is older than '{abi}'.",
                        fablex_abi::FABLEX_ABI_MIN_MAJOR,
                        fablex_abi::FABLEX_ABI_MIN_MINOR,
                        fablex_abi::FABLEX_ABI_MAJOR,
                        fablex_abi::FABLEX_ABI_MINOR
                    ),
                    format!("Update FableExt to support ABI '{abi}'."),
                )),
            },
            Some(Err(_)) => None,
        };
        if let Some((what, why, fix)) = abi_issue {
            diagnostics.push(
                Diagnostic::new(
                    fablex_scene::ErrorCode::FxE108,
                    Severity::Error,
                    what,
                    vec![manifest.mod_id.clone()],
                    why,
                    fix,
                )
                .with_location(mf_path.display().to_string()),
            );
        }
    }

    let mut vfs = VfsRegistry::new();
    vfs.register_exclusive_paths(&manifest.mod_id, &manifest.exclusive_paths);

    let assets_dir = mod_dir.join("assets");
    if assets_dir.is_dir() {
        for abs_file in collect_files_sorted(&assets_dir) {
            if let Ok(rel) = abs_file.strip_prefix(&assets_dir) {
                match VPath::from_relative_path(rel) {
                    Ok(vp) => {
                        vfs.mount_asset(&manifest.mod_id, vp, OverrideSource::FilePath(abs_file))
                    }
                    Err(err) => {
                        diagnostics.push(
                            Diagnostic::new(
                                fablex_scene::ErrorCode::FxE201,
                                Severity::Error,
                                format!("Invalid asset relative path '{}'", rel.display()),
                                vec![manifest.mod_id.clone()],
                                err.to_string(),
                                "Ensure all paths under assets/ use valid relative segments.",
                            )
                            .with_location(abs_file.display().to_string()),
                        );
                    }
                }
            }
        }
    }

    let new_assets_dir = mod_dir.join(fablex_scene::NEW_ASSETS_DIR);
    if new_assets_dir.is_dir() {
        for abs_file in collect_files_sorted(&new_assets_dir) {
            if let Ok(rel) = abs_file.strip_prefix(&new_assets_dir) {
                let vp = VPath::from_relative_path(rel)
                    .map_err(|e| e.to_string())
                    .and_then(|rel_vp| fablex_scene::additive_vpath(&manifest.mod_id, &rel_vp));
                if let Err(err) = vp {
                    diagnostics.push(
                        Diagnostic::new(
                            fablex_scene::ErrorCode::FxE201,
                            Severity::Error,
                            format!("Invalid new_assets relative path '{}'", rel.display()),
                            vec![manifest.mod_id.clone()],
                            err,
                            "Use relative forward-slash paths without ':' inside new_assets/.",
                        )
                        .with_location(abs_file.display().to_string()),
                    );
                }
            }
        }
    }

    let mut loaded_set = BTreeSet::new();
    loaded_set.insert(manifest.mod_id.clone());

    for patch_file in collect_mod_patch_files(mod_dir, &manifest) {
        validate_patch_json_schema(&schemas, &patch_file, &manifest.mod_id, &mut diagnostics);
        match PatchDocument::from_file(&patch_file, &manifest.mod_id) {
            Ok(doc) => {
                for cap in doc.required_patch_capabilities() {
                    if !manifest.required_capabilities.iter().any(|c| c == cap) {
                        diagnostics.push(
                            Diagnostic::new(
                                fablex_scene::ErrorCode::FxE111,
                                Severity::Error,
                                format!(
                                    "Mod '{}' uses a patch operation requiring capability '{cap}' without declaring it in manifest.json",
                                    manifest.mod_id
                                ),
                                vec![manifest.mod_id.clone()],
                                format!(
                                    "Patch '{}' uses an operation guarded by capability '{cap}', which must be listed in manifest.json `required_capabilities`.",
                                    patch_file.display()
                                ),
                                format!("Add \"{cap}\" to `required_capabilities` in manifest.json."),
                            )
                            .with_location(patch_file.display().to_string()),
                        );
                    }
                }
                vfs.record_patch_target(&manifest.mod_id, doc.target.clone());
                let mp = ModPatch {
                    mod_id: manifest.mod_id.clone(),
                    source_location: Some(patch_file.display().to_string()),
                    document: doc.clone(),
                };
                let sim = PatchEngine::simulate_without_base(&doc.target, &[mp], &loaded_set, None);
                diagnostics.extend(sim.diagnostics);
            }
            Err(diag) => diagnostics.push(diag),
        }
    }

    diagnostics.extend(vfs.take_diagnostics());
    let single_resolved = fablex_scene::ResolvedMod {
        mod_id: manifest.mod_id.clone(),
        manifest: manifest.clone(),
        mod_dir: Some(mod_dir.to_path_buf()),
        real_path: None,
        source_mod_name: None,
        priority: 0,
    };
    // Packaging sees only this mod, so references into declared dependencies are trusted here
    // and verified by `fablex check` on a full mods folder.
    diagnostics
        .extend(fablex_scene::collect_spatial_deltas_for_package(&single_resolved).diagnostics);
    diagnostics
        .extend(fablex_scene::collect_quest_graphs_for_package(&single_resolved).diagnostics);
    validate_mod_world_and_quest_schemas(&schemas, &manifest.mod_id, mod_dir, &mut diagnostics);
    diagnostics.extend(fablex_script::check_mod_scripts(
        &manifest.mod_id,
        mod_dir,
        &manifest,
    ));
    validate_mod_assets(&manifest.mod_id, mod_dir, &mut diagnostics);
    let _ = crate::mesh::lint_mod_meshes(&manifest.mod_id, mod_dir, &mut diagnostics);

    Ok((manifest, diagnostics))
}

fn collect_package_files(
    mod_dir: &Path,
    exclude_abs_out: Option<&Path>,
) -> Result<Vec<(PathBuf, String)>, String> {
    let mut entries = Vec::new();
    for abs_path in collect_files_sorted(mod_dir) {
        if let Some(excl) = exclude_abs_out {
            if fs::canonicalize(&abs_path).ok().as_deref() == Some(excl) {
                continue;
            }
        }
        let Ok(rel) = abs_path.strip_prefix(mod_dir) else {
            continue;
        };
        if should_exclude_relative(rel) {
            continue;
        }
        let posix_rel = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        entries.push((abs_path, posix_rel));
    }
    Ok(entries)
}

/// Files a packaged (or `fablex dev`-deployed) mod leaves out: build output, editor files,
/// runtime state and archives.
pub(crate) fn should_exclude_relative(rel: &Path) -> bool {
    // Editor and build folders, and coding-assistant notes, that `fablex new` creates at the
    // top of a mod.
    if let Some(first) = rel.components().next() {
        let first = first.as_os_str().to_string_lossy();
        // A local SDK dependency embeds its absolute path in the root manifest.
        // Keep identically named files inside runtime data directories.
        if ["Cargo.toml", "Cargo.lock", ".cargo"]
            .iter()
            .any(|name| first.eq_ignore_ascii_case(name))
        {
            return true;
        }
        if matches!(
            first.as_ref(),
            ".fablex" | ".vscode" | ".luarc.json" | "build" | "AGENTS.md" | "CLAUDE.md"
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

fn is_precompressed_container(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip") || ext.eq_ignore_ascii_case("minizip"))
}

fn write_mod_zip(
    zip_path: &Path,
    _mod_dir: &Path,
    manifest: &ModManifest,
    files: &[(PathBuf, String)],
    include_fomod: bool,
) -> Result<(), String> {
    let file = File::create(zip_path)
        .map_err(|e| format!("failed to create '{}': {e}", zip_path.display()))?;
    let writer = BufWriter::with_capacity(64 * 1024, file);
    let mut zip = ZipWriter::new(writer);

    let file_opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    for (abs_path, rel_posix) in files {
        let entry_name = format!("{}/{}", manifest.mod_id, rel_posix);
        let mut src = File::open(abs_path)
            .map_err(|e| format!("failed opening '{}': {e}", abs_path.display()))?;
        let file_len = src.metadata().map_or(0, |m| m.len());
        let method = if is_precompressed_container(abs_path) {
            CompressionMethod::Stored
        } else {
            CompressionMethod::Deflated
        };
        let entry_opts = SimpleFileOptions::default()
            .compression_method(method)
            .large_file(file_len >= u64::from(u32::MAX));
        zip.start_file(&entry_name, entry_opts)
            .map_err(|e| format!("failed adding '{entry_name}' to zip: {e}"))?;
        std::io::copy(&mut src, &mut zip)
            .map_err(|e| format!("failed streaming '{entry_name}' to zip: {e}"))?;
    }

    if include_fomod {
        let info_xml = build_fomod_info_xml(manifest);
        zip.start_file("fomod/info.xml", file_opts)
            .map_err(|e| format!("failed adding fomod/info.xml: {e}"))?;
        zip.write_all(info_xml.as_bytes())
            .map_err(|e| format!("failed writing fomod/info.xml: {e}"))?;

        let module_cfg_xml = build_fomod_module_config_xml(manifest);
        zip.start_file("fomod/ModuleConfig.xml", file_opts)
            .map_err(|e| format!("failed adding fomod/ModuleConfig.xml: {e}"))?;
        zip.write_all(module_cfg_xml.as_bytes())
            .map_err(|e| format!("failed writing fomod/ModuleConfig.xml: {e}"))?;
    }

    zip.finish()
        .map_err(|e| format!("failed finalizing zip '{}': {e}", zip_path.display()))?;
    Ok(())
}

fn build_fomod_info_xml(manifest: &ModManifest) -> String {
    let name = escape_xml(&manifest.name);
    let author = escape_xml(manifest.author.as_deref().unwrap_or("FableExt Author"));
    let version = escape_xml(&manifest.version);
    let description = escape_xml(
        manifest
            .description
            .as_deref()
            .unwrap_or("FableExt mod package"),
    );
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <fomod>\n\
         \x20 <Name>{name}</Name>\n\
         \x20 <Author>{author}</Author>\n\
         \x20 <Version>{version}</Version>\n\
         \x20 <Description>{description}</Description>\n"
    );
    if let Some(ref homepage) = manifest.homepage {
        xml.push_str(&format!("  <Website>{}</Website>\n", escape_xml(homepage)));
    }
    xml.push_str("</fomod>\n");
    xml
}

fn build_fomod_module_config_xml(manifest: &ModManifest) -> String {
    let name = escape_xml(&manifest.name);
    let mod_id = escape_xml(&manifest.mod_id);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <config xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" \
         xsi:noNamespaceSchemaLocation=\"http://qconsulting.ca/fo3/ModConfig5.0.xsd\">\n\
         \x20 <moduleName>{name}</moduleName>\n\
         \x20 <requiredInstallFiles>\n\
         \x20   <folder source=\"{mod_id}\" destination=\"{mod_id}\" priority=\"0\"/>\n\
         \x20 </requiredInstallFiles>\n\
         </config>\n"
    )
}

fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}
