//! `fablex texture` — pure-Rust `.dds` <-> ForzaTech `.swatchbin` / `.pb` compiler,
//! unpacker, inspector, and DirectX 12 texture safety linter.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use fablex_formats::{
    compile_dds_to_swatchbin, extract_zip_entry_from_file, lint_dds_summary, lint_texture_summary,
    parse_dds, parse_guid_str, parse_swatchbin, unpack_swatchbin_to_dds, DdsSummary,
    SwatchBinSummary, SwatchOutputContainer, TextureLintFinding, TextureLintSeverity, DDS_MAGIC,
};
use serde::Serialize;

use crate::cli::{TextureArgs, TextureCommand, TextureContainerArg};
use crate::commands::check::collect_files_sorted;

/// Maximum single texture size read into memory by `fablex texture` (256 MiB).
const MAX_TEXTURE_FILE_BYTES: u64 = 256 * 1024 * 1024;

/// Executes `fablex texture <info|pack|unpack|check>`.
pub fn execute(args: &TextureArgs) -> Result<ExitCode, String> {
    match &args.command {
        TextureCommand::Info { file, entry, json } => cmd_info(file, entry.as_deref(), *json),
        TextureCommand::Pack {
            input,
            out,
            container,
            guid,
            srgb,
            linear,
            strict,
            json,
        } => {
            let srgb_override = if *srgb {
                Some(true)
            } else if *linear {
                Some(false)
            } else {
                None
            };
            cmd_pack(
                input,
                out.as_deref(),
                container.to_format_container(),
                guid.as_deref(),
                srgb_override,
                *strict,
                *json,
            )
        }
        TextureCommand::Unpack {
            input,
            out,
            entry,
            json,
        } => cmd_unpack(input, out.as_deref(), entry.as_deref(), *json),
        TextureCommand::Check { path, strict, json } => cmd_check(path, *strict, *json),
    }
}

impl TextureContainerArg {
    const fn to_format_container(self) -> SwatchOutputContainer {
        match self {
            Self::GrubPc => SwatchOutputContainer::GrubPc,
            Self::GrubDurango => SwatchOutputContainer::GrubDurango,
            Self::DirectTxcb => SwatchOutputContainer::DirectTxcb,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum TextureSummaryPayload {
    Dds(DdsSummary),
    Swatchbin(SwatchBinSummary),
}

#[derive(Debug, Serialize)]
struct TextureInfoReport {
    schema: &'static str,
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    archive_entry: Option<String>,
    texture: TextureSummaryPayload,
    findings: Vec<TextureLintFinding>,
    ok: bool,
}

#[derive(Debug, Serialize)]
struct TexturePackReport {
    schema: &'static str,
    input: String,
    output: String,
    container: &'static str,
    summary: SwatchBinSummary,
    findings: Vec<TextureLintFinding>,
    bytes_written: usize,
}

#[derive(Debug, Serialize)]
struct TextureUnpackReport {
    schema: &'static str,
    input: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    archive_entry: Option<String>,
    output: String,
    source_summary: SwatchBinSummary,
    /// Dimensions and mip count of the written DDS (fewer mips than the source for a streaming
    /// stub, which holds only the smallest levels).
    written_width: u32,
    written_height: u32,
    written_mip_count: u16,
    bytes_written: usize,
}

#[derive(Debug, Serialize)]
struct TextureCheckFileResult {
    path: String,
    format: &'static str,
    width: u32,
    height: u32,
    mip_count: u16,
    dxgi_format: String,
    ok: bool,
    findings: Vec<TextureLintFinding>,
}

#[derive(Debug, Serialize)]
struct TextureCheckReport {
    schema: &'static str,
    target: String,
    ok: bool,
    files_checked: usize,
    errors: usize,
    warnings: usize,
    results: Vec<TextureCheckFileResult>,
}

fn read_texture_source(file: &Path, entry: Option<&str>) -> Result<(Vec<u8>, String), String> {
    if let Some(member) = entry {
        // Game archives use ForzaTech's own ZIP methods (LZX, encrypted entries), which the
        // generic zip crate can't read: go through the format crate's archive reader (which
        // also explains that `.minizip` streaming containers can't be read by entry).
        let cap = usize::try_from(MAX_TEXTURE_FILE_BYTES).unwrap_or(usize::MAX);
        let buf = extract_zip_entry_from_file(file, member, cap).map_err(|e| {
            format!(
                "failed extracting '{member}' from archive '{}': {e}",
                file.display()
            )
        })?;
        Ok((buf, member.to_owned()))
    } else {
        let meta =
            fs::metadata(file).map_err(|e| format!("failed to stat '{}': {e}", file.display()))?;
        if meta.len() > MAX_TEXTURE_FILE_BYTES {
            return Err(format!(
                "texture '{}' ({} bytes) exceeds 256 MiB texture CLI limit",
                file.display(),
                meta.len()
            ));
        }
        let bytes =
            fs::read(file).map_err(|e| format!("failed to read '{}': {e}", file.display()))?;
        Ok((bytes, file.display().to_string()))
    }
}

fn write_bytes_atomic(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed creating directory '{}': {e}", parent.display()))?;
        }
    }
    let tmp = dest.with_extension("fablex-tmp");
    fs::write(&tmp, bytes).map_err(|e| format!("failed writing '{}': {e}", tmp.display()))?;
    if fs::rename(&tmp, dest).is_err() {
        let _ = fs::remove_file(dest);
        fs::rename(&tmp, dest).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("failed finalizing '{}': {e}", dest.display())
        })?;
    }
    Ok(())
}

fn is_pb_hint(label: &str) -> bool {
    Path::new(label)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pb"))
}

fn cmd_info(file: &Path, entry: Option<&str>, json: bool) -> Result<ExitCode, String> {
    let (bytes, hint_name) = read_texture_source(file, entry)?;
    let (texture, findings) = if bytes.starts_with(&DDS_MAGIC) {
        let parsed = parse_dds(&bytes).map_err(|e| format!("invalid DDS '{hint_name}': {e}"))?;
        let findings = lint_dds_summary(&parsed.summary, Some(&hint_name));
        (TextureSummaryPayload::Dds(parsed.summary), findings)
    } else {
        let summary = parse_swatchbin(&bytes, is_pb_hint(&hint_name))
            .map_err(|e| format!("invalid ForzaTech texture '{hint_name}': {e}"))?;
        let findings = lint_texture_summary(&summary, Some(&hint_name), false);
        (TextureSummaryPayload::Swatchbin(summary), findings)
    };

    let has_errors = findings
        .iter()
        .any(|f| f.severity == TextureLintSeverity::Error);
    let report = TextureInfoReport {
        schema: "fablex.texture-info/1",
        path: file.display().to_string(),
        archive_entry: entry.map(str::to_owned),
        texture,
        findings,
        ok: !has_errors,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        match &report.texture {
            TextureSummaryPayload::Dds(d) => {
                println!(
                    "DDS Texture: {} ({})",
                    report.archive_entry.as_deref().unwrap_or(&report.path),
                    if d.has_dx10_header { "DX10" } else { "Legacy" }
                );
                println!(
                    "  Dimensions: {}x{}x{}  Mips: {}  Slices: {}{}",
                    d.width,
                    d.height,
                    d.depth,
                    d.mip_count,
                    d.array_size,
                    if d.is_cubemap { " (cubemap)" } else { "" }
                );
                println!(
                    "  Format: {:?}  Payload: {} bytes (expected: {:?})",
                    d.dxgi_format, d.payload_size, d.expected_payload_size
                );
            }
            TextureSummaryPayload::Swatchbin(s) => {
                println!(
                    "Swatchbin Texture: {} ({:?})",
                    report.archive_entry.as_deref().unwrap_or(&report.path),
                    s.container_kind
                );
                println!(
                    "  Dimensions: {}x{}x{}  Mips: {}  Slices: {}{}",
                    s.width,
                    s.height,
                    s.depth,
                    s.mip_count,
                    s.array_size,
                    if s.is_cubemap { " (cubemap)" } else { "" }
                );
                println!(
                    "  Format: {:?}  Payload: {} / {} bytes  TXCB v{}.{}",
                    s.dxgi_format,
                    s.payload_size,
                    s.total_bytes,
                    s.txcb_version_major,
                    s.txcb_version_minor
                );
                if let Some(ref g) = s.texture_guid {
                    println!("  GUID: {g}");
                }
            }
        }
        for f in &report.findings {
            println!(
                "  [{:?}] {}: {} (fix: {})",
                f.severity, f.rule, f.message, f.fix
            );
        }
    }

    Ok(if report.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

/// The name of a common picture format that `bytes` starts like, for people who pass the
/// picture itself instead of a `.dds`.
fn picture_kind(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG") {
        Some("PNG")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("JPEG")
    } else if bytes.starts_with(b"BM") {
        Some("BMP")
    } else {
        None
    }
}

fn cmd_pack(
    input: &Path,
    out: Option<&Path>,
    container: SwatchOutputContainer,
    guid_raw: Option<&str>,
    srgb_override: Option<bool>,
    strict: bool,
    json: bool,
) -> Result<ExitCode, String> {
    let (dds_bytes, hint_name) = read_texture_source(input, None)?;
    if let Some(kind) = picture_kind(&dds_bytes) {
        return Err(format!(
            "'{}' is a {kind} picture, and pack needs a .dds file. Open it in GIMP, paint.net or another editor that writes .dds, and export it as .dds with mipmaps (BC7, or BC1 for a simple picture without transparency). Then pack that file.",
            input.display()
        ));
    }
    let parsed_dds = parse_dds(&dds_bytes)
        .map_err(|e| format!("failed parsing DDS '{}': {e}", input.display()))?;

    let dest = out
        .map(Path::to_path_buf)
        .unwrap_or_else(|| input.with_extension("swatchbin"));

    // Run lint checks on the effective format (honoring `--srgb` / `--linear` overrides) before writing.
    let mut lint_dds = parsed_dds.summary.clone();
    if let Some(srgb) = srgb_override {
        lint_dds.dxgi_format = lint_dds.dxgi_format.with_srgb(srgb);
    }
    let findings = lint_dds_summary(&lint_dds, dest.to_str().or(Some(&hint_name)));
    let error_count = findings
        .iter()
        .filter(|f| f.severity == TextureLintSeverity::Error)
        .count();
    let warn_count = findings
        .iter()
        .filter(|f| f.severity == TextureLintSeverity::Warning)
        .count();
    if error_count > 0 || (strict && warn_count > 0) {
        let details: Vec<String> = findings
            .iter()
            .map(|f| {
                format!(
                    "  - [{:?}] {}: {}\n    fix: {}",
                    f.severity, f.rule, f.message, f.fix
                )
            })
            .collect();
        return Err(format!(
            "texture check failed for '{}' ({error_count} error(s), {warn_count} warning(s)); refusing to write '{}':\n{}",
            input.display(),
            dest.display(),
            details.join("\n")
        ));
    }

    let guid = match guid_raw {
        Some(g) => Some(parse_guid_str(g).map_err(|e| e.to_string())?),
        None => None,
    };
    let (summary, encoded) =
        compile_dds_to_swatchbin(&dds_bytes, container, guid, srgb_override)
            .map_err(|e| format!("failed compiling '{}' to swatchbin: {e}", input.display()))?;

    write_bytes_atomic(&dest, &encoded)?;

    let report = TexturePackReport {
        schema: "fablex.texture-pack/1",
        input: input.display().to_string(),
        output: dest.display().to_string(),
        container: container.as_str(),
        summary,
        findings,
        bytes_written: encoded.len(),
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "Packed {}x{} {:?} ({} mips, container={}) -> {} ({} bytes)",
            report.summary.width,
            report.summary.height,
            report.summary.dxgi_format,
            report.summary.mip_count,
            report.container,
            report.output,
            report.bytes_written
        );
        for f in &report.findings {
            println!("  [warn] {}: {} (fix: {})", f.rule, f.message, f.fix);
        }
        let format = report.summary.dxgi_format;
        if srgb_override.is_none() && format.with_srgb(true) != format {
            println!(
                "  [note] stored as linear data, which is right for normal and mask maps. For a picture with colors, pack again with --srgb, or the colors come out wrong (--linear hides this note)"
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_unpack(
    input: &Path,
    out: Option<&Path>,
    entry: Option<&str>,
    json: bool,
) -> Result<ExitCode, String> {
    let (swatch_bytes, hint_name) = read_texture_source(input, entry)?;
    let (summary, dds_bytes) = unpack_swatchbin_to_dds(&swatch_bytes, is_pb_hint(&hint_name))
        .map_err(|e| {
            if matches!(
                e,
                fablex_formats::FormatError::Truncated {
                    context: "swatchbin.unpack.streaming_stub",
                    ..
                }
            ) {
                format!(
                    "'{hint_name}' is a streaming stub: its high-resolution mips live in a streaming archive and the mips it holds don't form a complete tail ({e})"
                )
            } else {
                format!("failed unpacking '{hint_name}' to DDS: {e}")
            }
        })?;
    // A streaming stub unpacks to only the tail mips it holds; report what was written.
    let written = parse_dds(&dds_bytes)
        .map_err(|e| format!("unpacked DDS for '{hint_name}' did not re-parse: {e}"))?
        .summary;

    let dest = match out {
        Some(p) => p.to_path_buf(),
        None => match entry {
            Some(member) => Path::new(
                Path::new(member)
                    .file_name()
                    .unwrap_or_else(|| std::ffi::OsStr::new("texture.swatchbin")),
            )
            .with_extension("dds"),
            None => input.with_extension("dds"),
        },
    };
    write_bytes_atomic(&dest, &dds_bytes)?;

    let report = TextureUnpackReport {
        schema: "fablex.texture-unpack/1",
        input: input.display().to_string(),
        archive_entry: entry.map(str::to_owned),
        output: dest.display().to_string(),
        source_summary: summary,
        written_width: written.width,
        written_height: written.height,
        written_mip_count: written.mip_count,
        bytes_written: dds_bytes.len(),
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "Unpacked {}x{} {:?} ({} mips) -> {} ({} bytes)",
            report.written_width,
            report.written_height,
            report.source_summary.dxgi_format,
            report.written_mip_count,
            report.output,
            report.bytes_written
        );
        if report.written_mip_count < report.source_summary.mip_count {
            println!(
                "  [note] streaming stub: the source holds only the {} smallest of {} mips ({}x{} base); the rest live in a streaming archive.",
                report.written_mip_count,
                report.source_summary.mip_count,
                report.source_summary.width,
                report.source_summary.height
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn collect_texture_targets(path: &Path) -> Result<Vec<PathBuf>, String> {
    if path.is_file() {
        return Ok(vec![path.to_path_buf()]);
    }
    if !path.is_dir() {
        return Err(format!("'{}' does not exist", path.display()));
    }
    let is_tex_ext = |p: &Path| -> bool {
        p.extension().and_then(|e| e.to_str()).is_some_and(|ext| {
            ext.eq_ignore_ascii_case("dds")
                || ext.eq_ignore_ascii_case("swatchbin")
                || ext.eq_ignore_ascii_case("pb")
        })
    };

    // Single mod dir (`manifest.json`), `FableExtMods/` dir, or arbitrary texture directory.
    let mut files = Vec::new();
    if path.join("manifest.json").is_file() {
        for sub in ["assets", fablex_scene::NEW_ASSETS_DIR] {
            let d = path.join(sub);
            if d.is_dir() {
                files.extend(
                    collect_files_sorted(&d)
                        .into_iter()
                        .filter(|p| is_tex_ext(p)),
                );
            }
        }
    } else {
        for p in collect_files_sorted(path) {
            if is_tex_ext(&p) {
                files.push(p);
            }
        }
    }
    files.sort();
    files.dedup();
    Ok(files)
}

fn cmd_check(path: &Path, strict: bool, json: bool) -> Result<ExitCode, String> {
    let targets = collect_texture_targets(path)?;
    let mut results = Vec::with_capacity(targets.len());
    let mut total_errors = 0usize;
    let mut total_warnings = 0usize;

    for file in &targets {
        let (bytes, hint) = read_texture_source(file, None)?;
        let ext_is_dds = file
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("dds"));
        let item = if ext_is_dds || bytes.starts_with(&DDS_MAGIC) {
            match parse_dds(&bytes) {
                Ok(parsed) => {
                    let findings = lint_dds_summary(&parsed.summary, Some(&hint));
                    let errs = findings
                        .iter()
                        .filter(|f| f.severity == TextureLintSeverity::Error)
                        .count();
                    let warns = findings
                        .iter()
                        .filter(|f| f.severity == TextureLintSeverity::Warning)
                        .count();
                    total_errors += errs;
                    total_warnings += warns;
                    TextureCheckFileResult {
                        path: file.display().to_string(),
                        format: "dds",
                        width: parsed.summary.width,
                        height: parsed.summary.height,
                        mip_count: parsed.summary.mip_count,
                        dxgi_format: format!("{:?}", parsed.summary.dxgi_format),
                        ok: errs == 0 && (!strict || warns == 0),
                        findings,
                    }
                }
                Err(err) => {
                    total_errors += 1;
                    TextureCheckFileResult {
                        path: file.display().to_string(),
                        format: "dds",
                        width: 0,
                        height: 0,
                        mip_count: 0,
                        dxgi_format: "invalid".to_owned(),
                        ok: false,
                        findings: vec![TextureLintFinding {
                            rule: "corrupt_header",
                            severity: TextureLintSeverity::Error,
                            message: err.to_string(),
                            fix: "Re-export a valid Microsoft DDS file.".to_owned(),
                        }],
                    }
                }
            }
        } else {
            match parse_swatchbin(&bytes, is_pb_hint(&hint)) {
                Ok(summary) => {
                    let findings = lint_texture_summary(&summary, Some(&hint), true);
                    let errs = findings
                        .iter()
                        .filter(|f| f.severity == TextureLintSeverity::Error)
                        .count();
                    let warns = findings
                        .iter()
                        .filter(|f| f.severity == TextureLintSeverity::Warning)
                        .count();
                    total_errors += errs;
                    total_warnings += warns;
                    TextureCheckFileResult {
                        path: file.display().to_string(),
                        format: if is_pb_hint(&hint) { "pb" } else { "swatchbin" },
                        width: summary.width,
                        height: summary.height,
                        mip_count: summary.mip_count,
                        dxgi_format: format!("{:?}", summary.dxgi_format),
                        ok: errs == 0 && (!strict || warns == 0),
                        findings,
                    }
                }
                Err(err) => {
                    total_errors += 1;
                    TextureCheckFileResult {
                        path: file.display().to_string(),
                        format: if is_pb_hint(&hint) { "pb" } else { "swatchbin" },
                        width: 0,
                        height: 0,
                        mip_count: 0,
                        dxgi_format: "invalid".to_owned(),
                        ok: false,
                        findings: vec![TextureLintFinding {
                            rule: "corrupt_header",
                            severity: TextureLintSeverity::Error,
                            message: err.to_string(),
                            fix: "Re-pack a valid .swatchbin texture with `fablex texture pack`."
                                .to_owned(),
                        }],
                    }
                }
            }
        };
        results.push(item);
    }

    let ok = total_errors == 0 && (!strict || total_warnings == 0);
    let report = TextureCheckReport {
        schema: "fablex.texture-check/1",
        target: path.display().to_string(),
        ok,
        files_checked: results.len(),
        errors: total_errors,
        warnings: total_warnings,
        results,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "Texture check ({}): {} file(s) checked, {} error(s), {} warning(s)",
            if report.ok { "OK" } else { "FAIL" },
            report.files_checked,
            report.errors,
            report.warnings
        );
        for r in &report.results {
            if !r.findings.is_empty() {
                println!(
                    "  {} ({}x{}, {}):",
                    r.path, r.width, r.height, r.dxgi_format
                );
                for f in &r.findings {
                    println!(
                        "    [{:?}] {}: {} (fix: {})",
                        f.severity, f.rule, f.message, f.fix
                    );
                }
            }
        }
    }

    Ok(if report.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}
