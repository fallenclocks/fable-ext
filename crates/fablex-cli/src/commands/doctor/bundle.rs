//! Privacy-safe bug report bundle generator for `fablex doctor --bundle` (AUD-07).
//!
//! Writes a clean ZIP archive containing redacted doctor output, runtime logs, boot
//! breadcrumbs, and lockfile (when present) while strictly excluding `crash.dmp` and
//! scrubbing local OS user profile paths.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::{format_report_text, DoctorReport};

/// Maximum tail size copied from `fablex.jsonl` into a bug bundle (2 MiB) so uploads stay
/// comfortably within Discord/Nexus attachment limits.
const MAX_JSONL_BYTES: usize = 2 * 1024 * 1024;

/// Placeholder replacing scrubbed user profile directories.
pub const REDACTED_PROFILE: &str = "<USER_PROFILE>";

/// Summary of what [`create_bug_bundle`] wrote.
#[derive(Debug, Clone)]
pub struct BugBundleResult {
    /// Destination archive path.
    pub zip_path: PathBuf,
    /// Archive entries written inside the ZIP.
    pub included_files: Vec<String>,
}

/// Scrubs local user profile paths and usernames from plain text and JSON strings.
///
/// Handles raw Windows paths (`C:\Users\Alice\...`), JSON-escaped Windows paths
/// (`C:\\Users\\Alice\\...`), forward-slash Windows paths (`C:/Users/Alice/...`),
/// Linux `/home/<user>`, and macOS `/Users/<user>`, plus any explicit `USERPROFILE` /
/// `HOME` environment paths.
#[must_use]
pub fn redact_sensitive_paths(input: &str) -> String {
    let mut out = input.to_owned();

    // 1. Replace exact environment profile directories first (raw, forward-slash, JSON-escaped).
    for var in ["USERPROFILE", "HOME"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim_end_matches(['\\', '/']);
            if trimmed.len() >= 4 {
                out = replace_ascii_case_insensitive(&out, trimmed, REDACTED_PROFILE);
                let fwd = trimmed.replace('\\', "/");
                out = replace_ascii_case_insensitive(&out, &fwd, REDACTED_PROFILE);
                let json_escaped = trimmed.replace('\\', "\\\\");
                out = replace_ascii_case_insensitive(&out, &json_escaped, REDACTED_PROFILE);
            }
        }
    }

    // 2. Scrub generic Windows `<drive>:\Users\<name>`, `<drive>:\\Users\\<name>`, `<drive>:/Users/<name>`.
    out = scrub_windows_user_paths(&out);

    // 3. Scrub Unix/macOS `/home/<name>` and `/Users/<name>`.
    out = scrub_unix_home_paths(&out);

    out
}

fn is_path_terminator(b: u8) -> bool {
    matches!(
        b,
        b'\\'
            | b'/'
            | b'"'
            | b'\''
            | b' '
            | b'\t'
            | b'\r'
            | b'\n'
            | b','
            | b';'
            | b':'
            | b')'
            | b'}'
            | b']'
    )
}

fn replace_ascii_case_insensitive(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() || haystack.len() < needle.len() {
        return haystack.to_owned();
    }
    let hay_bytes = haystack.as_bytes();
    let needle_bytes = needle.as_bytes();
    let mut out = String::with_capacity(haystack.len());
    let mut i = 0;
    while i < hay_bytes.len() {
        if i + needle_bytes.len() <= hay_bytes.len()
            && hay_bytes[i..i + needle_bytes.len()].eq_ignore_ascii_case(needle_bytes)
        {
            out.push_str(replacement);
            i += needle_bytes.len();
        } else {
            let ch = haystack[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn match_sep(bytes: &[u8], pos: usize) -> Option<usize> {
    if pos + 2 <= bytes.len() && &bytes[pos..pos + 2] == b"\\\\" {
        Some(2)
    } else if pos < bytes.len() && (bytes[pos] == b'\\' || bytes[pos] == b'/') {
        Some(1)
    } else {
        None
    }
}

fn scrub_windows_user_paths(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 9 < bytes.len() && bytes[i].is_ascii_alphabetic() && bytes[i + 1] == b':' {
            if let Some(sep1) = match_sep(bytes, i + 2) {
                let u_start = i + 2 + sep1;
                if u_start + 5 <= bytes.len()
                    && bytes[u_start..u_start + 5].eq_ignore_ascii_case(b"Users")
                {
                    if let Some(sep2) = match_sep(bytes, u_start + 5) {
                        let name_start = u_start + 5 + sep2;
                        let mut end = name_start;
                        while end < bytes.len() && !is_path_terminator(bytes[end]) {
                            end += 1;
                        }
                        if end > name_start {
                            out.push_str(REDACTED_PROFILE);
                            i = end;
                            continue;
                        }
                    }
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn scrub_unix_home_paths(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        let prefix_len = if bytes[i..].starts_with(b"/home/") {
            Some(6)
        } else if bytes[i..].starts_with(b"/Users/") {
            Some(7)
        } else {
            None
        };
        if let Some(plen) = prefix_len {
            let name_start = i + plen;
            let mut end = name_start;
            while end < bytes.len() && !is_path_terminator(bytes[end]) {
                end += 1;
            }
            if end > name_start {
                out.push_str(REDACTED_PROFILE);
                i = end;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Resolves the output path for `fablex doctor --bundle [PATH]`.
#[must_use]
pub fn default_bundle_path(mods_dir: Option<&Path>) -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let name = format!("fablex_bug_bundle_{ts}.zip");
    if let Some(mods) = mods_dir.filter(|p| p.is_dir()) {
        mods.join("_runtime").join(name)
    } else {
        PathBuf::from(name)
    }
}

/// Creates a privacy-safe diagnostic ZIP archive containing redacted doctor results, logs,
/// boot breadcrumbs, and lockfile — strictly excluding `crash.dmp`.
pub fn create_bug_bundle(
    report: &DoctorReport,
    mods_dir: Option<&Path>,
    game_dir: Option<&Path>,
    out_path: &Path,
) -> Result<BugBundleResult, String> {
    if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating '{}': {e}", parent.display()))?;
    }

    let file = File::create(out_path)
        .map_err(|e| format!("failed creating bundle '{}': {e}", out_path.display()))?;
    let mut writer = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut included = Vec::new();

    let mut add_text = |name: &str, content: &str| -> Result<(), String> {
        let scrubbed = redact_sensitive_paths(content);
        writer
            .start_file(name, opts)
            .map_err(|e| format!("zip entry '{name}': {e}"))?;
        writer
            .write_all(scrubbed.as_bytes())
            .map_err(|e| format!("write '{name}': {e}"))?;
        included.push(name.to_owned());
        Ok(())
    };

    let readme = concat!(
        "FableExt Privacy-Safe Bug Report Bundle\n",
        "=======================================\n\n",
        "This archive was generated by `fablex doctor --bundle`.\n",
        "- Local user profile paths (Windows C:\\Users\\<name> and Unix /home/<name>) have been redacted.\n",
        "- Memory dumps (crash.dmp) are strictly excluded so this ZIP is safe to share publicly on GitHub, Nexus, or Discord.\n",
        "- Review any custom mod paths if you installed Fable outside a standard Steam library.\n"
    );
    add_text("README.txt", readme)?;

    let doctor_json = serde_json::to_string_pretty(report)
        .map_err(|e| format!("serialize doctor report: {e}"))?;
    add_text("doctor.json", &(doctor_json + "\n"))?;
    add_text("doctor.txt", &format_report_text(report))?;

    if let Some(mods) = mods_dir {
        let logs_dir = mods.join("_runtime").join("logs");

        if let Some(jsonl) = read_tail_utf8(&logs_dir.join("fablex.jsonl"), MAX_JSONL_BYTES) {
            add_text("fablex.jsonl", &jsonl)?;
        }
        if let Ok(proxy_boot) = fs::read_to_string(logs_dir.join("proxy_boot.txt")) {
            add_text("proxy_boot.txt", &proxy_boot)?;
        }
        if let Ok(last_boot) = fs::read_to_string(logs_dir.join("last_boot.json")) {
            add_text("last_boot.json", &last_boot)?;
        }

        // Include lockfile if present in FableExtMods/ or game root.
        let lock_candidates = [
            Some(mods.join("fablex.lock.json")),
            game_dir.map(|g| g.join("fablex.lock.json")),
        ];
        for cand in lock_candidates.into_iter().flatten() {
            if let Ok(lock_raw) = fs::read_to_string(&cand) {
                add_text("fablex.lock.json", &lock_raw)?;
                break;
            }
        }

        // If a crash report exists, copy ONLY safe text/JSON metadata (never `crash.dmp`).
        if let Some(latest_zip) = latest_crash_zip(&mods.join("_runtime").join("crash_reports")) {
            for (src_name, dst_name) in [
                ("SUMMARY.txt", "latest_crash/SUMMARY.txt"),
                ("attribution.json", "latest_crash/attribution.json"),
                ("causal.json", "latest_crash/causal.json"),
            ] {
                if let Some(text) = read_zip_text_entry(&latest_zip, src_name, 512 * 1024) {
                    add_text(dst_name, &text)?;
                }
            }
        }
    }

    writer
        .finish()
        .map_err(|e| format!("finalize bundle '{}': {e}", out_path.display()))?;

    Ok(BugBundleResult {
        zip_path: out_path.to_path_buf(),
        included_files: included,
    })
}

fn read_tail_utf8(path: &Path, max_bytes: usize) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    if bytes.len() <= max_bytes {
        return Some(String::from_utf8_lossy(&bytes).into_owned());
    }
    let slice = &bytes[bytes.len() - max_bytes..];
    // Align to the next newline so we keep valid JSONL lines.
    let start = slice.iter().position(|&b| b == b'\n').map_or(0, |i| i + 1);
    Some(String::from_utf8_lossy(&slice[start..]).into_owned())
}

fn latest_crash_zip(crash_dir: &Path) -> Option<PathBuf> {
    let mut zips: Vec<PathBuf> = fs::read_dir(crash_dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("crash_report_") && n.ends_with(".zip"))
        })
        .collect();
    zips.sort();
    zips.pop()
}

fn read_zip_text_entry(zip_path: &Path, entry_name: &str, max_bytes: u64) -> Option<String> {
    let file = File::open(zip_path).ok()?;
    let mut archive = ZipArchive::new(file).ok()?;
    let entry = archive.by_name(entry_name).ok()?;
    let mut out = String::new();
    entry.take(max_bytes).read_to_string(&mut out).ok()?;
    Some(out)
}
