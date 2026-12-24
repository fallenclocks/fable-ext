//! `fablex inspect` — inspects ForzaTech binary assets, archives, archive members (`--entry`),
//! SQLite `.slt` schemas, and applies/traces `.patch.json` provenance chains, semantic diffs
//! (`--diff`), `--game-build` conditions, and binary preview exports (`--write-preview`) on `.bxml`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use fablex_bridge_api::VPath;
use fablex_formats::{
    diff_bxml_documents, extract_zip_entry_from_file, inspect_bytes, inspect_file,
    normalize_zip_entry_path, AssetInspection, BxmlDiffEntry, BxmlDiffKind, BxmlDocument,
    BxmlSummary, SltInspection, ZipCompressionMethod, DEFAULT_MAX_ZIP_ENTRY_BYTES,
};
use fablex_scene::{
    discover_mods_dir, DataDocument, Diagnostic, LoadOrderInput, LoadOrderSolver, ModPatch,
    PatchDocument, PatchEngine, ProvenanceTrace, Severity, SolveOptions, TypedValue, VfsRegistry,
};
use serde::Serialize;

use crate::bxml_adapter::{bxml_to_data_document, data_to_bxml_document_with_base};
use crate::cli::InspectArgs;
use crate::commands::check::collect_mod_patch_files;

#[derive(Debug, Serialize)]
struct BxmlInspectPayload {
    format: &'static str,
    file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    entry: Option<String>,
    summary: BxmlSummary,
    /// Typed patch view of the document (what `.patch.json` selectors and ops act on).
    document: DataDocument,
}

/// One `--diff` entry with values shown in the same typed view as `document`.
#[derive(Debug, Serialize)]
struct DiffJsonEntry {
    path: String,
    kind: BxmlDiffKind,
    attribute: Option<String>,
    before: Option<TypedValue>,
    after: Option<TypedValue>,
}

impl From<BxmlDiffEntry> for DiffJsonEntry {
    fn from(e: BxmlDiffEntry) -> Self {
        let typed = |v: Option<String>| v.map(|s| TypedValue::infer_from_attr_string(&s));
        Self {
            path: e.path,
            kind: e.kind,
            attribute: e.attribute,
            before: typed(e.before),
            after: typed(e.after),
        }
    }
}

#[derive(Debug, Serialize)]
struct BxmlTracePayload {
    format: &'static str,
    file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    entry: Option<String>,
    target: String,
    load_order: Vec<String>,
    summary: BxmlSummary,
    /// Typed patch view of the patched document.
    document: DataDocument,
    provenance: ProvenanceTrace,
    #[serde(skip_serializing_if = "Option::is_none")]
    diff: Option<Vec<DiffJsonEntry>>,
    diagnostics: Vec<Diagnostic>,
}

/// Executes `fablex inspect <file_or_archive> [--entry <path>] [--trace] [--patches <mods_dir>] [--diff] [--write-preview <out>] [--game-build <ver>] [--json]`.
pub fn execute(args: &InspectArgs) -> Result<(), String> {
    if args.trace {
        return execute_bxml_trace(args);
    }
    if args.patches.is_some() {
        return Err("--patches requires --trace on a .bxml file".to_owned());
    }
    if args.diff {
        return Err("--diff requires --trace on a .bxml file".to_owned());
    }
    if args.write_preview.is_some() {
        return Err("--write-preview requires --trace on a .bxml file".to_owned());
    }
    if args.game_build.is_some() {
        return Err("--game-build requires --trace on a .bxml file".to_owned());
    }

    let path = &args.file_or_archive;
    if !path.is_file() {
        return Err(format!("asset file '{}' does not exist", path.display()));
    }

    let (entry_norm, entry_bytes, inspection) = if let Some(ref entry_raw) = args.entry {
        let norm_entry = normalize_zip_entry_path(entry_raw);
        let bytes = extract_zip_entry_from_file(path, entry_raw, DEFAULT_MAX_ZIP_ENTRY_BYTES)
            .map_err(|e| {
                format!(
                    "failed to extract entry '{}' from '{}': {e}",
                    norm_entry,
                    path.display()
                )
            })?;
        let insp = inspect_bytes(&bytes, Some(&norm_entry)).map_err(|e| {
            format!(
                "failed to inspect entry '{}' in '{}': {e}",
                norm_entry,
                path.display()
            )
        })?;
        (Some(norm_entry), Some(bytes), insp)
    } else {
        let insp = inspect_file(path)
            .map_err(|e| format!("failed to inspect '{}': {e}", path.display()))?;
        (None, None, insp)
    };

    match inspection {
        AssetInspection::Unknown {
            size_bytes,
            magic_hex,
        } => {
            if let Some(ref entry) = entry_norm {
                return Err(format!(
                    "unrecognized or empty/truncated asset entry '{entry}' in '{}' ({size_bytes} bytes, magic=0x{magic_hex})",
                    path.display()
                ));
            }
            return Err(format!(
                "unrecognized or empty/truncated asset '{}' ({size_bytes} bytes, magic=0x{magic_hex})",
                path.display()
            ));
        }
        AssetInspection::Slt(SltInspection::EncryptedTfit { size_bytes, .. })
            if size_bytes < 16 =>
        {
            if let Some(ref entry) = entry_norm {
                return Err(format!(
                    "truncated .slt entry '{entry}' in '{}' ({size_bytes} bytes; minimum 16-byte header required)",
                    path.display()
                ));
            }
            return Err(format!(
                "truncated .slt file '{}' ({size_bytes} bytes; minimum 16-byte header required)",
                path.display()
            ));
        }
        AssetInspection::Bxml(summary) => {
            let bytes = match entry_bytes {
                Some(b) => b,
                None => fs::read(path)
                    .map_err(|e| format!("failed to read '{}': {e}", path.display()))?,
            };
            let doc = BxmlDocument::from_bytes(&bytes)
                .map_err(|e| format!("failed to parse .bxml '{}': {e}", path.display()))?;
            if args.json {
                let payload = BxmlInspectPayload {
                    format: "bxml",
                    file: path.display().to_string(),
                    entry: entry_norm,
                    summary,
                    document: bxml_to_data_document(&doc)
                        .map_err(|e| format!("failed to build typed view: {e}"))?,
                };
                let out = serde_json::to_string_pretty(&payload)
                    .map_err(|e| format!("failed to serialize BXML inspection JSON: {e}"))?;
                println!("{out}");
            } else {
                print_bxml_human(path, entry_norm.as_deref(), &summary, &doc);
            }
            return Ok(());
        }
        other => {
            if args.json {
                let out = serde_json::to_string_pretty(&other)
                    .map_err(|e| format!("failed to serialize inspection JSON: {e}"))?;
                println!("{out}");
            } else {
                print_inspection_human(path, entry_norm.as_deref(), &other);
            }
        }
    }

    Ok(())
}

fn execute_bxml_trace(args: &InspectArgs) -> Result<(), String> {
    let path = &args.file_or_archive;
    if !path.is_file() {
        if args.entry.is_some() {
            return Err(format!("archive file '{}' does not exist", path.display()));
        }
        return Err(format!("BXML file '{}' does not exist", path.display()));
    }

    let (entry_norm, match_path, bytes) = if let Some(ref entry_raw) = args.entry {
        let norm_entry = normalize_zip_entry_path(entry_raw);
        let extracted = extract_zip_entry_from_file(path, entry_raw, DEFAULT_MAX_ZIP_ENTRY_BYTES)
            .map_err(|e| {
            format!(
                "failed to extract entry '{}' from '{}': {e}",
                norm_entry,
                path.display()
            )
        })?;
        let virtual_match_path = PathBuf::from(&norm_entry);
        (Some(norm_entry), virtual_match_path, extracted)
    } else {
        let raw =
            fs::read(path).map_err(|e| format!("failed to read '{}': {e}", path.display()))?;
        (None, path.clone(), raw)
    };

    let bxml_doc = BxmlDocument::from_bytes(&bytes).map_err(|e| match entry_norm {
        Some(ref entry) => format!(
            "failed to parse .bxml entry '{entry}' in '{}': {e}",
            path.display()
        ),
        None => format!("failed to parse .bxml '{}': {e}", path.display()),
    })?;
    let base_data_doc = bxml_to_data_document(&bxml_doc)
        .map_err(|e| format!("failed to convert .bxml to DataDocument: {e}"))?;

    let mut load_order_ids = Vec::new();
    let mut diagnostics = Vec::new();
    let mut matching_patches: Vec<ModPatch> = Vec::new();
    let mut target_vpath: Option<VPath> = None;

    if let Some(ref mods_dir) = args.patches {
        let discovered = discover_mods_dir(mods_dir).map_err(|d| d.to_string())?;
        let lo_input = discovered
            .default_load_order_path
            .clone()
            .map(LoadOrderInput::File);
        let solved = LoadOrderSolver::solve(
            &discovered.candidates,
            discovered.diagnostics,
            &SolveOptions {
                load_order: lo_input,
                game_build: args.game_build.clone(),
                available_domains: None,
                ..SolveOptions::default()
            },
        );
        diagnostics.extend(solved.diagnostics);
        load_order_ids = solved.load_order_ids;

        let mut vfs = VfsRegistry::new();
        let mut exact_or_suffix_matches = Vec::new();
        let mut basename_matches = Vec::new();
        let inspected_norm = normalize_rel_for_match(&match_path);
        let inspected_norm_lower = inspected_norm.to_ascii_lowercase();
        let inspected_base = match_path.file_name().and_then(|n| n.to_str());

        for resolved in &solved.ordered_mods {
            vfs.register_exclusive_paths(&resolved.mod_id, &resolved.manifest.exclusive_paths);
            let Some(ref mod_dir) = resolved.mod_dir else {
                continue;
            };
            let mod_config =
                fablex_scene::load_mod_config_json(mods_dir, mod_dir, &resolved.mod_id);
            for pfile in collect_mod_patch_files(mod_dir, &resolved.manifest) {
                match PatchDocument::from_file(&pfile, &resolved.mod_id) {
                    Ok(raw_doc) => {
                        let (bound_doc, cfg_errors) = raw_doc.bind_config(mod_config.as_ref());
                        for (code, msg) in cfg_errors {
                            diagnostics.push(
                                Diagnostic::new(
                                    code,
                                    Severity::Error,
                                    "Config-driven patch binding failed type validation",
                                    vec![resolved.mod_id.clone()],
                                    msg,
                                    "Update _config/<mod_id>.toml to match the expected value type.",
                                )
                                .with_location(pfile.display().to_string()),
                            );
                        }
                        let Some(doc) = bound_doc else {
                            continue;
                        };
                        let target_str = doc.target.as_str();
                        let target_lower = target_str.to_ascii_lowercase();
                        let is_exact_or_suffix = inspected_norm_lower == target_lower
                            || inspected_norm_lower.ends_with(&format!("/{target_lower}"));
                        let is_basename = inspected_base.is_some_and(|b| {
                            Path::new(target_str)
                                .file_name()
                                .and_then(|n| n.to_str())
                                .is_some_and(|tb| tb.eq_ignore_ascii_case(b))
                        });
                        if is_exact_or_suffix {
                            vfs.record_patch_target(&resolved.mod_id, doc.target.clone());
                            exact_or_suffix_matches.push(ModPatch {
                                mod_id: resolved.mod_id.clone(),
                                source_location: Some(pfile.display().to_string()),
                                document: doc,
                            });
                        } else if is_basename {
                            basename_matches.push(ModPatch {
                                mod_id: resolved.mod_id.clone(),
                                source_location: Some(pfile.display().to_string()),
                                document: doc,
                            });
                        }
                    }
                    Err(diag) => diagnostics.push(diag),
                }
            }
        }

        if exact_or_suffix_matches.is_empty() {
            for m in &basename_matches {
                vfs.record_patch_target(&m.mod_id, m.document.target.clone());
            }
            matching_patches = basename_matches;
        } else {
            matching_patches = exact_or_suffix_matches;
        }

        diagnostics.extend(vfs.take_diagnostics());
        target_vpath = matching_patches.first().map(|m| m.document.target.clone());
    }

    let resolved_vpath = match target_vpath {
        Some(vp) => vp,
        None => derive_fallback_vpath(&match_path)?,
    };

    let loaded_set: BTreeSet<String> = load_order_ids.iter().cloned().collect();
    let apply_res = PatchEngine::apply_to_document(
        &resolved_vpath,
        &base_data_doc,
        &matching_patches,
        &loaded_set,
        args.game_build.as_deref(),
    );
    diagnostics.extend(apply_res.diagnostics);

    let patched_data_doc = apply_res.document.unwrap_or(base_data_doc);
    let patched_bxml = data_to_bxml_document_with_base(&patched_data_doc, Some(&bxml_doc))
        .map_err(|e| format!("failed to convert patched DataDocument back to BXML: {e}"))?;
    let diff_entries = args
        .diff
        .then(|| diff_bxml_documents(&bxml_doc, &patched_bxml));

    let encoded_bytes_res = patched_bxml.to_bytes();
    let encoded_len = encoded_bytes_res
        .as_ref()
        .map(Vec::len)
        .unwrap_or(bytes.len());
    let summary = patched_bxml.summary(encoded_len);

    let has_errors = diagnostics.iter().any(|d| d.severity == Severity::Error);

    if !has_errors {
        if let Some(ref out_path) = args.write_preview {
            let encoded_bytes = encoded_bytes_res
                .map_err(|e| format!("failed to serialize patched .bxml preview: {e}"))?;
            let round_trip = BxmlDocument::from_bytes(&encoded_bytes)
                .map_err(|e| format!("patched .bxml preview round-trip decode failed: {e}"))?;
            if round_trip != patched_bxml {
                return Err("patched .bxml preview round-trip verification mismatch".to_owned());
            }
            if let Some(parent) = out_path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|e| {
                        format!(
                            "failed to create preview output directory '{}': {e}",
                            parent.display()
                        )
                    })?;
                }
            }
            fs::write(out_path, &encoded_bytes).map_err(|e| {
                format!(
                    "failed to write patched .bxml preview '{}': {e}",
                    out_path.display()
                )
            })?;
        }
    }

    if args.json {
        let payload = BxmlTracePayload {
            format: "bxml",
            file: path.display().to_string(),
            entry: entry_norm,
            target: resolved_vpath.as_str().to_owned(),
            load_order: load_order_ids,
            summary,
            document: patched_data_doc,
            provenance: apply_res.provenance,
            diff: diff_entries.map(|d| d.into_iter().map(DiffJsonEntry::from).collect()),
            diagnostics: diagnostics.clone(),
        };
        let out = serde_json::to_string_pretty(&payload)
            .map_err(|e| format!("failed to serialize trace JSON: {e}"))?;
        println!("{out}");
    } else {
        if let Some(ref entry) = entry_norm {
            println!(
                "BXML: {}!{} (v{}, root=<{}>, nodes={}, attrs={}, depth={})",
                path.display(),
                entry,
                summary.version,
                summary.root_tag,
                summary.node_count,
                summary.attribute_count,
                summary.max_depth
            );
        } else {
            println!(
                "BXML: {} (v{}, root=<{}>, nodes={}, attrs={}, depth={})",
                path.display(),
                summary.version,
                summary.root_tag,
                summary.node_count,
                summary.attribute_count,
                summary.max_depth
            );
        }
        if !load_order_ids.is_empty() {
            println!("Load order: {}", load_order_ids.join(" -> "));
        }
        println!("{}", apply_res.provenance.format_report());
        if let Some(ref diffs) = diff_entries {
            print_bxml_diff_human(diffs);
        }
        for diag in &diagnostics {
            println!("{diag}");
            println!("  why: {}", diag.why);
            println!("  fix: {}", diag.how_to_fix);
        }
        if !has_errors {
            if let Some(ref out_path) = args.write_preview {
                println!(
                    "Wrote patched BXML preview ({encoded_len} bytes) -> {}",
                    out_path.display()
                );
            }
        }
    }

    if has_errors {
        let err_lines: Vec<String> = diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .map(ToString::to_string)
            .collect();
        return Err(format!(
            "patch trace encountered error(s):\n{}",
            err_lines.join("\n")
        ));
    }

    Ok(())
}

fn normalize_rel_for_match(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    raw.strip_prefix("./").unwrap_or(&raw).to_owned()
}

fn derive_fallback_vpath(path: &Path) -> Result<VPath, String> {
    let normalized = normalize_rel_for_match(path);
    if let Ok(vp) = VPath::new(&normalized) {
        return Ok(vp);
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("document.bxml");
    VPath::new(name).map_err(|e| format!("invalid inspect target path '{}': {e}", path.display()))
}

fn print_bxml_diff_human(diffs: &[BxmlDiffEntry]) {
    if diffs.is_empty() {
        println!("Diff: (no semantic changes)");
        return;
    }
    println!("Diff ({} change(s)):", diffs.len());
    for entry in diffs {
        match entry.kind {
            BxmlDiffKind::AddedNode => {
                println!("  + {}", entry.path);
            }
            BxmlDiffKind::RemovedNode => {
                println!("  - {}", entry.path);
            }
            BxmlDiffKind::AddedAttribute => {
                let attr = entry.attribute.as_deref().unwrap_or("<unknown>");
                let after = entry
                    .after
                    .as_ref()
                    .map(|v| format_bxml_value_compact(v))
                    .unwrap_or_else(|| "<none>".to_owned());
                println!("  + {}/@{attr} = {after}", entry.path);
            }
            BxmlDiffKind::RemovedAttribute => {
                let attr = entry.attribute.as_deref().unwrap_or("<unknown>");
                let before = entry
                    .before
                    .as_ref()
                    .map(|v| format_bxml_value_compact(v))
                    .unwrap_or_else(|| "<none>".to_owned());
                println!("  - {}/@{attr} = {before}", entry.path);
            }
            BxmlDiffKind::ChangedAttribute => {
                let attr = entry.attribute.as_deref().unwrap_or("<unknown>");
                let before = entry
                    .before
                    .as_ref()
                    .map(|v| format_bxml_value_compact(v))
                    .unwrap_or_else(|| "<none>".to_owned());
                let after = entry
                    .after
                    .as_ref()
                    .map(|v| format_bxml_value_compact(v))
                    .unwrap_or_else(|| "<none>".to_owned());
                println!("  - {}/@{attr} = {before}", entry.path);
                println!("  + {}/@{attr} = {after}", entry.path);
            }
        }
    }
}

fn format_bxml_value_compact(val: &str) -> String {
    // Show numbers and booleans bare and other text quoted, using the same lossless
    // inference the patch engine sees.
    fablex_scene::TypedValue::infer_from_attr_string(val).display_compact()
}

fn print_bxml_human(path: &Path, entry: Option<&str>, summary: &BxmlSummary, doc: &BxmlDocument) {
    println!(
        "Format: BXML (v{}, {} bytes)\nRoot: <{}>\nNodes: {}, Attributes: {}, Max depth: {}",
        summary.version,
        summary.total_bytes,
        summary.root_tag,
        summary.node_count,
        summary.attribute_count,
        summary.max_depth
    );
    if let Some(entry_path) = entry {
        println!("File: {}!{entry_path}", path.display());
    } else {
        println!("File: {}", path.display());
    }
    print_bxml_node_tree(&doc.root, 0);
}

fn print_bxml_node_tree(node: &fablex_formats::BxmlNode, indent: usize) {
    let pad = "  ".repeat(indent);
    let attrs: Vec<String> = node
        .attributes
        .iter()
        .map(|a| format!("{}={:?}", a.name, a.value))
        .collect();
    if attrs.is_empty() {
        println!("{pad}<{}>", node.tag);
    } else {
        println!("{pad}<{} {}>", node.tag, attrs.join(" "));
    }
    for child in &node.children {
        print_bxml_node_tree(child, indent + 1);
    }
}

fn print_inspection_human(path: &Path, entry: Option<&str>, inspection: &AssetInspection) {
    if let Some(entry_path) = entry {
        println!("File: {}!{entry_path}", path.display());
    } else {
        println!("File: {}", path.display());
    }
    match inspection {
        AssetInspection::ModelBin(m) => {
            println!(
                "Format: ModelBin ('Grub' v{}.{}, {:?}, {} blobs, {} bytes)",
                m.header.version_major,
                m.header.version_minor,
                m.header.endian,
                m.header.blob_count,
                m.total_bytes
            );
            for chunk in &m.chunks {
                println!(
                    "  blob {} v{}.{} offset={} size={} meta={}",
                    chunk.tag_str,
                    chunk.version_major,
                    chunk.version_minor,
                    chunk.data_offset,
                    chunk.data_size,
                    chunk.metadata_count
                );
            }
            println!(
                "More detail (metadata, names, decoded meshes, JSON schema): fablex mesh info {}{}",
                path.display(),
                entry.map(|e| format!(" --entry {e}")).unwrap_or_default()
            );
        }
        AssetInspection::SwatchBin(s) => {
            println!(
                "Format: SwatchBin ({:?}, {}x{}, mips={}, dxgi={:?}, {} bytes)",
                s.container_kind, s.width, s.height, s.mip_count, s.dxgi_format, s.total_bytes
            );
        }
        AssetInspection::MaterialBin(m) => {
            println!(
                "Format: MaterialBin ({:?} v{}.{}, {} chunks, {} bytes)",
                m.container_kind, m.version_major, m.version_minor, m.chunk_count, m.total_bytes
            );
            for c in &m.chunks {
                println!(
                    "  chunk {} v{}.{} size={} name={:?}",
                    c.tag, c.version_major, c.version_minor, c.data_size, c.name
                );
            }
        }
        AssetInspection::ShaderBin(s) => {
            println!(
                "Format: ShaderBin ({:?} v{}, {} chunks, {} bytes)",
                s.container_kind, s.version, s.chunk_count, s.total_bytes
            );
        }
        AssetInspection::StrTable(s) => {
            println!(
                "Format: StrTable ({:?} v{}, {} entries, {} bytes)",
                s.dialect, s.version, s.entry_count, s.total_bytes
            );
            for key in &s.sample_keys {
                println!("  sample: {key}");
            }
        }
        AssetInspection::ZipArchive(z) => {
            println!(
                "Format: ZipArchive (entries={}, zip64={}, has_forza_lzx={}, has_forza_lzx_encrypted={}, encrypted_entries={}, {} bytes)",
                z.total_entries,
                z.is_zip64,
                z.has_forza_lzx,
                z.has_forza_lzx_encrypted,
                z.encrypted_entry_count,
                z.total_bytes
            );
            for entry in &z.entries {
                let method_label = match entry.compression_method {
                    ZipCompressionMethod::Store => "store (method 0)".to_owned(),
                    ZipCompressionMethod::Deflate => "deflate (method 8)".to_owned(),
                    ZipCompressionMethod::ForzaLzx => "forza_lzx (method 21)".to_owned(),
                    ZipCompressionMethod::ForzaLzxEncrypted => {
                        "forza_lzx_encrypted (method 22, encrypted)".to_owned()
                    }
                    ZipCompressionMethod::Lz4 => "lz4 (method 31)".to_owned(),
                    ZipCompressionMethod::Other(id) => format!("other (method {id})"),
                };
                println!(
                    "  {} | method={} | compressed={} | uncompressed={} | encrypted={}",
                    entry.name,
                    method_label,
                    entry.compressed_size,
                    entry.uncompressed_size,
                    entry.is_encrypted
                );
            }
        }
        AssetInspection::MiniZip(mz) => {
            println!(
                "Format: MiniZip (PGZP v{}, dir_entries={}, folders={}, sub_chunks={}, {} bytes)",
                mz.version, mz.num_dir_entries, mz.num_folders, mz.num_sub_chunks, mz.total_bytes
            );
        }
        AssetInspection::Slt(SltInspection::Sqlite3(schema)) => {
            println!(
                "Format: SLT SQLite 3 (page_size={}, pages={}, encoding={}, tables={}, {} bytes)",
                schema.page_size,
                schema.page_count,
                schema.encoding,
                schema.tables.len(),
                schema.size_bytes
            );
            for table in &schema.tables {
                let cols: Vec<String> = table
                    .columns
                    .iter()
                    .map(|c| format!("{}:{}", c.name, c.col_type))
                    .collect();
                println!("  table {} ({})", table.name, cols.join(", "));
            }
        }
        AssetInspection::Slt(SltInspection::EncryptedTfit {
            size_bytes,
            header_hex,
            note,
        }) => {
            println!(
                "Format: SLT Encrypted/Non-SQLite (TFIT)\nSize: {size_bytes} bytes\nHeader: 0x{header_hex}\nNote: {note}"
            );
        }
        AssetInspection::Bxml(_) | AssetInspection::Unknown { .. } => {}
    }
}
