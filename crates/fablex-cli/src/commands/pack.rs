//! `fablex pack` — runs strict preflight validation on a single mod directory and
//! packages a clean Nexus/MO2-ready `.zip` archive (optionally with FOMOD XML metadata).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use fablex_bridge_api::{OverrideSource, VPath};
use fablex_scene::{
    Diagnostic, ModManifest, ModPatch, PatchDocument, PatchEngine, Severity, VfsRegistry,
};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use std::process::ExitCode;

use serde::Serialize;

use crate::cli::PackArgs;
use crate::commands::check::{
    collect_files_sorted, collect_mod_patch_files, should_exclude_relative,
    validate_manifest_json_schema, validate_mod_assets, validate_mod_world_and_quest_schemas,
    validate_patch_json_schema,
};
use crate::schemas::SchemaSuite;

#[derive(Debug, Serialize)]
struct PackReport {
    schema: &'static str,
    ok: bool,
    mod_id: String,
    version: String,
    out: Option<String>,
    file_count: usize,
    fomod: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    diagnostics: Vec<Diagnostic>,
}

/// Executes `fablex pack <mod_dir> [--out <zip_path>] [--fomod] [--json]`.
pub fn execute(args: &PackArgs) -> Result<ExitCode, String> {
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
        if args.json {
            let report = PackReport {
                schema: "fablex.pack/1",
                ok: false,
                mod_id: manifest.mod_id,
                version: manifest.version,
                out: None,
                file_count: 0,
                fomod: args.fomod,
                diagnostics,
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
            );
            return Ok(ExitCode::from(1));
        }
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

    if !args.json {
        for d in diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Warning)
        {
            eprintln!("{d}\n  why: {}\n  fix: {}", d.why, d.how_to_fix);
        }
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

    if fs::symlink_metadata(&out_zip).is_ok_and(|meta| !meta.is_file()) {
        return Err(format!(
            "Choose a regular archive destination instead of '{}'.",
            out_zip.display()
        ));
    }
    let abs_out = fs::canonicalize(&out_zip).ok();
    if let Some(existing) = &abs_out {
        if existing.starts_with(fs::canonicalize(mod_dir).map_err(|e| e.to_string())?)
            && !existing
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        {
            return Err(format!("Refusing to replace a source file inside the mod: '{}'. Choose a separate .zip destination.", existing.display()));
        }
    }
    let fomod_toml_path = mod_dir.join(crate::commands::fomod::FOMOD_TOML_FILE_NAME);
    let compiled_fomod = if fomod_toml_path.is_file() {
        let raw = fs::read_to_string(&fomod_toml_path)
            .map_err(|e| format!("failed reading '{}': {e}", fomod_toml_path.display()))?;
        Some(crate::commands::fomod::compile_fomod_toml(
            &raw, mod_dir, &manifest,
        )?)
    } else {
        None
    };
    let effective_fomod = args.fomod || compiled_fomod.is_some();

    let files = collect_package_files(mod_dir, abs_out.as_deref())?;
    validate_archive_paths(&manifest.mod_id, &files, effective_fomod)?;
    validate_package_files(mod_dir, &manifest, &files)?;

    // Write into an adjacent temporary file and rename atomically so a mid-write I/O error
    // never leaves a partial archive at `out_zip`.
    let parent = out_zip
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| {
        format!(
            "failed to create temporary archive in '{}': {e}",
            parent.display()
        )
    })?;
    write_mod_zip(
        tmp.as_file_mut(),
        &manifest,
        &files,
        effective_fomod,
        compiled_fomod.as_ref(),
    )?;
    tmp.persist(&out_zip)
        .map_err(|e| format!("failed to finalize archive '{}': {e}", out_zip.display()))?;

    if args.json {
        let report = PackReport {
            schema: "fablex.pack/1",
            ok: true,
            mod_id: manifest.mod_id,
            version: manifest.version,
            out: Some(out_zip.display().to_string()),
            file_count: files.len(),
            fomod: effective_fomod,
            diagnostics,
        };
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        let fomod_label = if compiled_fomod.is_some() {
            " + FOMOD (compiled from fomod.toml)"
        } else if effective_fomod {
            " + FOMOD"
        } else {
            ""
        };
        println!(
            "Packed '{}' ({} file(s){fomod_label}) -> {}",
            manifest.mod_id,
            files.len(),
            out_zip.display()
        );
    }
    Ok(ExitCode::SUCCESS)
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
    super::check::validate_config_ui(&schemas, &manifest.mod_id, mod_dir, &mut diagnostics);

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

    let mods_parent = mod_dir.parent().unwrap_or(mod_dir);
    let mod_config = fablex_scene::load_mod_config_json(mods_parent, mod_dir, &manifest.mod_id);
    for patch_file in collect_mod_patch_files(mod_dir, &manifest) {
        validate_patch_json_schema(&schemas, &patch_file, &manifest.mod_id, &mut diagnostics);
        match PatchDocument::from_file(&patch_file, &manifest.mod_id) {
            Ok(doc) => {
                let loc = patch_file.display().to_string();
                let (bound_doc, bind_errors) = doc.bind_config(mod_config.as_ref());
                for (code, msg) in bind_errors {
                    diagnostics.push(
                        Diagnostic::new(
                            code,
                            Severity::Error,
                            format!("Config-bound patch error in '{}'", manifest.mod_id),
                            vec![manifest.mod_id.clone()],
                            msg,
                            "Ensure config.defaults.toml matches the expected value_type of value_from_config.",
                        )
                        .with_location(loc.clone()),
                    );
                }
                let doc = bound_doc.unwrap_or(doc);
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
    diagnostics.extend(super::check::check_native_plugin_dll_deps(
        &manifest.mod_id,
        mod_dir,
        &manifest,
        None,
    ));
    find_leftovers(&manifest, mod_dir, &mut diagnostics);

    Ok((manifest, diagnostics))
}

/// Build folders whose DLL may be newer than the copy that gets packed.
const BUILD_DIRS: [&str; 7] = [
    "target/release",
    "target/x86_64-pc-windows-msvc/release",
    "target/x86_64-pc-windows-gnu/release",
    "build/Release",
    "build/RelWithDebInfo",
    "build",
    "out",
];

/// Warns about what is easily packed by accident: files and names that `fablex new` made up,
/// and a plugin older than its last build.
fn find_leftovers(manifest: &ModManifest, mod_dir: &Path, diagnostics: &mut Vec<Diagnostic>) {
    let mut warn = |code, location: &Path, what: String, why: &str, fix: String| {
        diagnostics.push(
            Diagnostic::new(
                code,
                Severity::Warning,
                what,
                vec![manifest.mod_id.clone()],
                why,
                fix,
            )
            .with_location(location.display().to_string()),
        );
    };
    let mf_path = mod_dir.join("manifest.json");
    if manifest.author.as_deref() == Some(super::new::PLACEHOLDER_AUTHOR) {
        warn(
            fablex_scene::ErrorCode::FxE101,
            &mf_path,
            format!("The author is still '{}'", super::new::PLACEHOLDER_AUTHOR),
            "Players see this name in their mod manager.",
            "Put your name in \"author\" in manifest.json.".to_owned(),
        );
    }
    let sample = mod_dir.join("assets").join(super::new::SAMPLE_ASSET);
    if sample.is_file() {
        warn(
            fablex_scene::ErrorCode::FxE203,
            &sample,
            "The sample file from `fablex new` is still in the mod".to_owned(),
            "It is a made-up file to practice on. The game has no such file.",
            format!("Delete '{}'.", sample.display()),
        );
    }
    for patch in collect_mod_patch_files(mod_dir, manifest) {
        let is_sample = fs::read_to_string(&patch).is_ok_and(|text| {
            serde_json::from_str::<serde_json::Value>(&text)
                .is_ok_and(|v| v["target"] == super::new::SAMPLE_ASSET)
        });
        if is_sample {
            warn(
                fablex_scene::ErrorCode::FxE201,
                &patch,
                "The sample patch from `fablex new` is still in the mod".to_owned(),
                "It changes a made-up file that the game does not have, so it does nothing.",
                format!(
                    "Point it at a real game file, or delete '{}' and its line in manifest.json.",
                    patch.display()
                ),
            );
        }
    }
    let plugins = manifest.tiers.iter().flat_map(|t| &t.plugins);
    for plugin in plugins {
        let packed = mod_dir.join(plugin.as_str());
        let (Some(name), Some(packed_at)) = (packed.file_name(), modified(&packed)) else {
            continue;
        };
        let newer = BUILD_DIRS
            .iter()
            .map(|dir| mod_dir.join(dir).join(name))
            .filter(|built| *built != packed)
            .filter_map(|built| Some((modified(&built)?, built)))
            .filter(|(at, _)| *at > packed_at)
            .max();
        let Some((_, built)) = newer else { continue };
        // A copy can have a later time than its source, or the same bytes with an older one.
        if fs::read(&built).ok() != fs::read(&packed).ok() {
            warn(
                fablex_scene::ErrorCode::FxE406,
                &packed,
                format!("'{}' is older than your last build", plugin.as_str()),
                "The package gets the old plugin, without your latest changes.",
                format!("Copy '{}' over it and pack again.", built.display()),
            );
        }
    }
}

fn modified(file: &Path) -> Option<std::time::SystemTime> {
    fs::metadata(file).and_then(|m| m.modified()).ok()
}

/// Validate the names actually extracted, including generated installer files.
/// A Unix build host can otherwise produce distinct entries that alias on Windows.
fn validate_archive_paths(
    mod_id: &str,
    files: &[(PathBuf, String)],
    fomod: bool,
) -> Result<(), String> {
    let mut entries = BTreeMap::new();
    let metadata = ["fomod/info.xml", "fomod/ModuleConfig.xml"];
    for name in files
        .iter()
        .map(|(_, path)| format!("{mod_id}/{path}"))
        .chain(metadata.into_iter().filter(|_| fomod).map(str::to_owned))
    {
        VPath::new(name.as_str())
            .map_err(|error| format!("Invalid archive path '{name}': {error}"))?;
        if let Some(other) = entries.insert(name.to_uppercase(), name.clone()) {
            return Err(format!("Archive paths collide on Windows: '{other}' and '{name}'. Rename one before packing."));
        }
    }
    for (key, name) in &entries {
        for (offset, _) in key.match_indices('/') {
            if let Some(other) = entries.get(&key[..offset]) {
                return Err(format!("Archive paths collide on Windows: '{other}' is a file and a directory for '{name}'."));
            }
        }
    }
    Ok(())
}

/// Development runs search build directories. Only exact archive paths work on a clean install.
fn validate_package_files(
    mod_dir: &Path,
    manifest: &ModManifest,
    files: &[(PathBuf, String)],
) -> Result<(), String> {
    let shipped: BTreeSet<_> = files.iter().map(|(_, name)| name.as_str()).collect();
    let mut missing = Vec::new();
    for name in [
        "manifest.json",
        "config.defaults.toml",
        fablex_sdk::CONFIG_UI_FILE_NAME,
    ] {
        if !shipped.contains(name) && (name == "manifest.json" || mod_dir.join(name).exists()) {
            missing.push(format!(
                "Missing '{name}'. Ship a regular file and choose a separate archive destination."
            ));
        }
    }
    if let Some(tiers) = &manifest.tiers {
        for (kind, entries) in [("script", &tiers.scripts), ("patch", &tiers.patches)] {
            for entry in entries {
                let name = entry.as_str();
                if !shipped.contains(name) {
                    missing.push(format!("Missing {kind} '{name}'. Stage it at its declared path outside excluded folders."));
                }
            }
        }
        for plugin in &tiers.plugins {
            let name = plugin.as_str();
            if !shipped.contains(name) {
                missing.push(format!("Missing native plugin '{name}'. Build the release library and copy it to '{}' before packing. If its path is excluded, update tiers.plugins to use plugins/ instead. Build directories are never searched by pack.", mod_dir.join(name).display()));
            }
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "preflight check failed for '{}'. Archive contents are incomplete:\n{}",
            manifest.mod_id,
            missing.join("\n")
        ))
    }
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
            .map(|c| c.as_os_str().to_str())
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| format!("Archive path is not UTF-8: '{}'", rel.display()))?
            .join("/");
        entries.push((abs_path, posix_rel));
    }
    Ok(entries)
}

fn is_precompressed_container(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip") || ext.eq_ignore_ascii_case("minizip"))
}

fn write_mod_zip(
    file: &mut File,
    manifest: &ModManifest,
    files: &[(PathBuf, String)],
    include_fomod: bool,
    compiled_fomod: Option<&crate::commands::fomod::CompiledFomod>,
) -> Result<(), String> {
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
        let (info_xml, module_cfg_xml) = if let Some(compiled) = compiled_fomod {
            (
                compiled.info_xml.clone(),
                compiled.module_config_xml.clone(),
            )
        } else {
            (
                build_fomod_info_xml(manifest),
                build_fomod_module_config_xml(manifest),
            )
        };
        zip.start_file("fomod/info.xml", file_opts)
            .map_err(|e| format!("failed adding fomod/info.xml: {e}"))?;
        zip.write_all(info_xml.as_bytes())
            .map_err(|e| format!("failed writing fomod/info.xml: {e}"))?;

        zip.start_file("fomod/ModuleConfig.xml", file_opts)
            .map_err(|e| format!("failed adding fomod/ModuleConfig.xml: {e}"))?;
        zip.write_all(module_cfg_xml.as_bytes())
            .map_err(|e| format!("failed writing fomod/ModuleConfig.xml: {e}"))?;
    }

    zip.finish()
        .map_err(|e| format!("failed finalizing zip: {e}"))?
        .flush()
        .map_err(|e| format!("failed flushing zip: {e}"))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_case_aliases_file_directory_conflicts_and_fomod_metadata_collisions() {
        let entry = |path: &str| (PathBuf::new(), path.to_owned());
        for files in [
            vec![entry("plugins/demo.dll"), entry("Plugins/DEMO.dll")],
            vec![entry("plugins"), entry("Plugins/demo.dll")],
            vec![entry(r"plugins\demo.dll")],
        ] {
            assert!(validate_archive_paths("demo", &files, false).is_err());
        }
        let files = [entry("INFO.xml")];
        assert!(validate_archive_paths("fomod", &files, false).is_ok());
        assert!(validate_archive_paths("fomod", &files, true).is_err());
        assert!(validate_archive_paths("demo", &files, true).is_ok());
    }
}
