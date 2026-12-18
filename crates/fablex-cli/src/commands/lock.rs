//! `fablex lock` — deterministic, streaming cryptographic modpack & bug-reproduction lockfiles
//! (`export`, `verify`, `diff`).
//!
//! Captures the exact solved topological load order, mod versions, trust levels, co-save schemas,
//! `_config/disabled_mods.toml`, `_config/fablex.toml` `[pipelines.winners]`, and 64 KiB
//! constant-memory streaming SHA-256 content Merkle digests across every installed mod file.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::process::ExitCode;

use fablex_scene::{check_mods_dir, ModTrustLevel, SceneCheckOptions};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::cli::{LockArgs, LockCommand};
use crate::commands::check::collect_files_sorted;
use crate::commands::pack::should_exclude_relative;

/// Schema version tag written into `fablex.lock.json`.
pub const LOCKFILE_SCHEMA: &str = "fablex.lockfile/1";

/// Default lockfile filename inside a `FableExtMods/` directory.
pub const DEFAULT_LOCKFILE_NAME: &str = "fablex.lock.json";

const STREAM_BUF_BYTES: usize = 64 * 1024;

/// Single file digest entry inside a [`LockedModEntry`] (included when `--include-files` is set).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedFileEntry {
    /// Forward-slash relative path inside `<mod_id>/`.
    pub path: String,
    /// File length in bytes.
    pub size: u64,
    /// Lowercase 64-hex SHA-256 digest.
    pub sha256: String,
}

/// Deterministic content and metadata lock record for one active mod.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedModEntry {
    /// Mod identifier.
    pub mod_id: String,
    /// Human-readable mod name.
    pub name: String,
    /// Declared SemVer version string.
    pub version: String,
    /// Trust surface classification (`sandboxed`, `game_memory_access`, or `native`).
    pub trust_level: ModTrustLevel,
    /// Declared `cosave.schema` version (`1` by default).
    pub cosave_schema: u32,
    /// Direct dependency version ranges declared in `manifest.json`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dependencies: BTreeMap<String, String>,
    /// Number of packaged files hashed under `<mod_id>/`.
    pub file_count: usize,
    /// Total bytes across all hashed files under `<mod_id>/`.
    pub total_bytes: u64,
    /// Lowercase 64-hex SHA-256 of `<mod_id>/manifest.json`.
    pub manifest_sha256: String,
    /// Merkle SHA-256 digest over `(relative_path, size, file_sha256)` for every packaged file.
    pub tree_sha256: String,
    /// Optional per-file manifest (populated when exported with `--include-files`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<LockedFileEntry>,
}

/// Complete `fablex.lock.json` document (`fablex.lockfile/1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FablexLockfile {
    /// Schema identifier (`"fablex.lockfile/1"`).
    pub schema: String,
    /// Optional game build version string passed at export time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_build: Option<String>,
    /// Solved topological load order from lowest to highest priority.
    pub load_order: Vec<String>,
    /// Player-disabled mods from `_config/disabled_mods.toml`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_mods: Vec<String>,
    /// Pinned `[pipelines.winners]` from `_config/fablex.toml`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pipeline_winners: BTreeMap<String, String>,
    /// Active mods in `load_order` sequence with cryptographic tree digests.
    pub mods: Vec<LockedModEntry>,
    /// Canonical SHA-256 digest over `(load_order, disabled_mods, pipeline_winners, mods[*].tree_sha256)`.
    pub lock_digest: String,
}

/// Executes `fablex lock <export|verify|diff>`.
pub fn execute(args: &LockArgs) -> Result<ExitCode, String> {
    match &args.command {
        LockCommand::Export {
            mods_dir,
            out,
            game_build,
            include_files,
            json,
        } => cmd_export(
            mods_dir,
            out.as_deref(),
            game_build.as_deref(),
            *include_files,
            *json,
        ),
        LockCommand::Verify {
            mods_dir,
            lock,
            json,
        } => cmd_verify(mods_dir, lock.as_deref(), *json),
        LockCommand::Diff { a, b, json } => cmd_diff(a, b, *json),
    }
}

fn hex_digest(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Computes a 64 KiB constant-memory streaming SHA-256 digest and byte count for `path`.
fn stream_sha256_file(path: &Path) -> Result<(String, u64), String> {
    let mut file =
        File::open(path).map_err(|e| format!("failed opening '{}': {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; STREAM_BUF_BYTES];
    let mut total = 0u64;
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("failed reading '{}': {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total = total.saturating_add(n as u64);
    }
    let digest = hasher.finalize();
    Ok((hex_digest(&digest), total))
}

#[derive(Debug, Default, Deserialize)]
struct DisabledModsToml {
    #[serde(default)]
    disabled: Vec<String>,
}

fn read_disabled_mods_sorted(mods_dir: &Path) -> BTreeSet<String> {
    let path = mods_dir.join("_config").join("disabled_mods.toml");
    let Ok(raw) = fs::read_to_string(path) else {
        return BTreeSet::new();
    };
    let Ok(doc) = toml::from_str::<DisabledModsToml>(&raw) else {
        return BTreeSet::new();
    };
    doc.disabled
        .into_iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

fn read_pipeline_winners_sorted(mods_dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let path = mods_dir.join("_config").join("fablex.toml");
    let Ok(raw) = fs::read_to_string(path) else {
        return out;
    };
    let Ok(val) = toml::from_str::<toml::Value>(&raw) else {
        return out;
    };
    if let Some(tbl) = val
        .get("pipelines")
        .and_then(|p| p.get("winners"))
        .and_then(toml::Value::as_table)
    {
        for (seam, mod_id) in tbl {
            if let Some(id) = mod_id.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                let s = seam.trim();
                if !s.is_empty() {
                    out.insert(s.to_owned(), id.to_owned());
                }
            }
        }
    }
    out
}

/// Builds a fresh [`FablexLockfile`] from a `FableExtMods/` directory on disk.
pub fn build_lockfile(
    mods_dir: &Path,
    game_build: Option<&str>,
    include_files: bool,
) -> Result<FablexLockfile, String> {
    if !mods_dir.is_dir() {
        return Err(format!(
            "mods directory '{}' does not exist or is not a directory",
            mods_dir.display()
        ));
    }

    let disabled_set = read_disabled_mods_sorted(mods_dir);
    let pipeline_winners = read_pipeline_winners_sorted(mods_dir);

    let opts = SceneCheckOptions {
        game_build: game_build.map(str::to_owned),
        excluded_mods: disabled_set.clone(),
        pipeline_winners: pipeline_winners.clone(),
        ..SceneCheckOptions::default()
    };
    let outcome = check_mods_dir(mods_dir, &opts);

    let mut locked_mods = Vec::with_capacity(outcome.resolved_mods.len());
    for resolved in &outcome.resolved_mods {
        let mod_dir = resolved.mod_dir.as_deref().ok_or_else(|| {
            format!(
                "resolved mod '{}' has no backing directory on disk",
                resolved.mod_id
            )
        })?;
        let mf_path = mod_dir.join("manifest.json");
        let (manifest_sha256, _) = stream_sha256_file(&mf_path)?;

        let mut tree_hasher = Sha256::new();
        let mut file_entries = Vec::new();
        let mut file_count = 0usize;
        let mut total_bytes = 0u64;

        for abs_file in collect_files_sorted(mod_dir) {
            let Ok(rel) = abs_file.strip_prefix(mod_dir) else {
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
            if posix_rel == DEFAULT_LOCKFILE_NAME {
                continue;
            }
            let (sha256, size) = stream_sha256_file(&abs_file)?;
            tree_hasher.update(posix_rel.as_bytes());
            tree_hasher.update([0u8]);
            tree_hasher.update(size.to_le_bytes());
            tree_hasher.update(sha256.as_bytes());
            tree_hasher.update(b"\n");
            file_count += 1;
            total_bytes = total_bytes.saturating_add(size);
            if include_files {
                file_entries.push(LockedFileEntry {
                    path: posix_rel,
                    size,
                    sha256,
                });
            }
        }

        let tree_sha256 = hex_digest(&tree_hasher.finalize());
        let cosave_schema = resolved.manifest.cosave.map_or(1, |c| c.schema.max(1));

        locked_mods.push(LockedModEntry {
            mod_id: resolved.mod_id.clone(),
            name: resolved.manifest.name.clone(),
            version: resolved.manifest.version.clone(),
            trust_level: resolved.manifest.trust_level(),
            cosave_schema,
            dependencies: resolved.manifest.dependencies.clone(),
            file_count,
            total_bytes,
            manifest_sha256,
            tree_sha256,
            files: file_entries,
        });
    }

    let load_order = outcome.report.load_order;
    let disabled_mods: Vec<String> = disabled_set.into_iter().collect();
    let lock_digest =
        compute_overall_lock_digest(&load_order, &disabled_mods, &pipeline_winners, &locked_mods);

    Ok(FablexLockfile {
        schema: LOCKFILE_SCHEMA.to_owned(),
        game_build: game_build.map(str::to_owned),
        load_order,
        disabled_mods,
        pipeline_winners,
        mods: locked_mods,
        lock_digest,
    })
}

fn compute_overall_lock_digest(
    load_order: &[String],
    disabled_mods: &[String],
    pipeline_winners: &BTreeMap<String, String>,
    mods: &[LockedModEntry],
) -> String {
    let mut h = Sha256::new();
    h.update(LOCKFILE_SCHEMA.as_bytes());
    h.update([0u8]);
    for id in load_order {
        h.update(b"order:");
        h.update(id.as_bytes());
        h.update(b"\n");
    }
    for id in disabled_mods {
        h.update(b"disabled:");
        h.update(id.as_bytes());
        h.update(b"\n");
    }
    for (seam, winner) in pipeline_winners {
        h.update(b"winner:");
        h.update(seam.as_bytes());
        h.update(b"=");
        h.update(winner.as_bytes());
        h.update(b"\n");
    }
    for m in mods {
        h.update(b"mod:");
        h.update(m.mod_id.as_bytes());
        h.update(b"@");
        h.update(m.version.as_bytes());
        h.update(b":");
        h.update(m.tree_sha256.as_bytes());
        h.update(b"\n");
    }
    hex_digest(&h.finalize())
}

/// Loads a lockfile, or builds one from the files on disk when `path` is a `FableExtMods/`
/// folder. A folder is always hashed fresh (a `fablex.lock.json` saved inside it may be stale);
/// pass that file's path explicitly to compare against the saved lockfile instead.
fn load_lockfile_or_dir(path: &Path) -> Result<FablexLockfile, String> {
    if path.is_dir() {
        return build_lockfile(path, None, false);
    }
    read_lockfile_json(path)
}

/// `true` for a 64-character lowercase or uppercase hex SHA-256 digest.
fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// First 12 characters of a digest for display (the whole string when shorter).
fn short_digest(s: &str) -> &str {
    s.get(..12).unwrap_or(s)
}

fn read_lockfile_json(path: &Path) -> Result<FablexLockfile, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("failed reading lockfile '{}': {e}", path.display()))?;
    let parsed: FablexLockfile = serde_json::from_str(&raw)
        .map_err(|e| format!("invalid lockfile '{}': {e}", path.display()))?;
    if parsed.schema != LOCKFILE_SCHEMA {
        return Err(format!(
            "unsupported lockfile schema '{}' in '{}' (expected '{LOCKFILE_SCHEMA}')",
            parsed.schema,
            path.display()
        ));
    }
    let bad_digest = |what: String, value: &str| {
        format!(
            "invalid lockfile '{}': {what} is not a 64-character SHA-256 hex digest ('{value}')",
            path.display()
        )
    };
    if !is_sha256_hex(&parsed.lock_digest) {
        return Err(bad_digest("lock_digest".to_owned(), &parsed.lock_digest));
    }
    for m in &parsed.mods {
        for (field, value) in [
            ("manifest_sha256", &m.manifest_sha256),
            ("tree_sha256", &m.tree_sha256),
        ] {
            if !is_sha256_hex(value) {
                return Err(bad_digest(format!("mods['{}'].{field}", m.mod_id), value));
            }
        }
        for f in &m.files {
            if !is_sha256_hex(&f.sha256) {
                return Err(bad_digest(
                    format!("mods['{}'].files['{}'].sha256", m.mod_id, f.path),
                    &f.sha256,
                ));
            }
        }
    }
    Ok(parsed)
}

fn write_atomic(dest: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed creating '{}': {e}", parent.display()))?;
        }
    }
    let tmp = dest.with_extension("lock.tmp");
    fs::write(&tmp, content.as_bytes())
        .map_err(|e| format!("failed writing '{}': {e}", tmp.display()))?;
    if fs::rename(&tmp, dest).is_err() {
        let _ = fs::remove_file(dest);
        fs::rename(&tmp, dest).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("failed committing '{}': {e}", dest.display())
        })?;
    }
    Ok(())
}

fn cmd_export(
    mods_dir: &Path,
    out: Option<&Path>,
    game_build: Option<&str>,
    include_files: bool,
    json: bool,
) -> Result<ExitCode, String> {
    let lockfile = build_lockfile(mods_dir, game_build, include_files)?;
    let pretty =
        serde_json::to_string_pretty(&lockfile).map_err(|e| format!("serialize lockfile: {e}"))?;

    let dest = out
        .map(Path::to_path_buf)
        .unwrap_or_else(|| mods_dir.join(DEFAULT_LOCKFILE_NAME));
    write_atomic(&dest, &(pretty.clone() + "\n"))?;

    if json {
        println!("{pretty}");
    } else {
        println!(
            "Exported lockfile ({} active mod(s), digest {}...) -> {}",
            lockfile.mods.len(),
            short_digest(&lockfile.lock_digest),
            dest.display()
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// Structured drift item reported by `fablex lock verify` and `fablex lock diff`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LockDrift {
    /// Mod present in baseline lockfile is missing from target.
    MissingMod {
        /// Missing mod identifier.
        mod_id: String,
        /// Expected version in baseline.
        expected_version: String,
    },
    /// Mod is active in target but absent from baseline lockfile.
    AddedMod {
        /// Newly added mod identifier.
        mod_id: String,
        /// Active version in target.
        version: String,
    },
    /// Mod version string changed between baseline and target.
    VersionChanged {
        /// Mod identifier.
        mod_id: String,
        /// Baseline version.
        expected: String,
        /// Target version.
        actual: String,
    },
    /// Mod file tree bytes changed (`tree_sha256` mismatch).
    ContentModified {
        /// Mod identifier.
        mod_id: String,
        /// Expected tree SHA-256.
        expected_tree_sha256: String,
        /// Actual tree SHA-256.
        actual_tree_sha256: String,
    },
    /// Resolved topological load order differs.
    LoadOrderChanged {
        /// Expected load order.
        expected: Vec<String>,
        /// Actual load order.
        actual: Vec<String>,
    },
    /// `_config/disabled_mods.toml` set differs.
    DisabledModsChanged {
        /// Expected disabled mods.
        expected: Vec<String>,
        /// Actual disabled mods.
        actual: Vec<String>,
    },
    /// `[pipelines.winners]` in `_config/fablex.toml` differs.
    PipelineWinnersChanged {
        /// Expected winners map.
        expected: BTreeMap<String, String>,
        /// Actual winners map.
        actual: BTreeMap<String, String>,
    },
}

/// Compares `expected` against `actual` and returns all deterministic [`LockDrift`] items.
#[must_use]
pub fn diff_lockfiles(expected: &FablexLockfile, actual: &FablexLockfile) -> Vec<LockDrift> {
    let mut drifts = Vec::new();
    let exp_map: BTreeMap<&str, &LockedModEntry> = expected
        .mods
        .iter()
        .map(|m| (m.mod_id.as_str(), m))
        .collect();
    let act_map: BTreeMap<&str, &LockedModEntry> =
        actual.mods.iter().map(|m| (m.mod_id.as_str(), m)).collect();

    for (&id, exp_mod) in &exp_map {
        match act_map.get(id) {
            None => drifts.push(LockDrift::MissingMod {
                mod_id: id.to_owned(),
                expected_version: exp_mod.version.clone(),
            }),
            Some(act_mod) => {
                if exp_mod.version != act_mod.version {
                    drifts.push(LockDrift::VersionChanged {
                        mod_id: id.to_owned(),
                        expected: exp_mod.version.clone(),
                        actual: act_mod.version.clone(),
                    });
                }
                if exp_mod.tree_sha256 != act_mod.tree_sha256 {
                    drifts.push(LockDrift::ContentModified {
                        mod_id: id.to_owned(),
                        expected_tree_sha256: exp_mod.tree_sha256.clone(),
                        actual_tree_sha256: act_mod.tree_sha256.clone(),
                    });
                }
            }
        }
    }

    for (&id, act_mod) in &act_map {
        if !exp_map.contains_key(id) {
            drifts.push(LockDrift::AddedMod {
                mod_id: id.to_owned(),
                version: act_mod.version.clone(),
            });
        }
    }

    if expected.load_order != actual.load_order {
        drifts.push(LockDrift::LoadOrderChanged {
            expected: expected.load_order.clone(),
            actual: actual.load_order.clone(),
        });
    }
    if expected.disabled_mods != actual.disabled_mods {
        drifts.push(LockDrift::DisabledModsChanged {
            expected: expected.disabled_mods.clone(),
            actual: actual.disabled_mods.clone(),
        });
    }
    if expected.pipeline_winners != actual.pipeline_winners {
        drifts.push(LockDrift::PipelineWinnersChanged {
            expected: expected.pipeline_winners.clone(),
            actual: actual.pipeline_winners.clone(),
        });
    }

    drifts
}

#[derive(Debug, Serialize)]
struct LockVerifyReport {
    schema: &'static str,
    mods_dir: String,
    lockfile: String,
    ok: bool,
    expected_digest: String,
    actual_digest: String,
    drifts: Vec<LockDrift>,
}

fn cmd_verify(mods_dir: &Path, lock_path: Option<&Path>, json: bool) -> Result<ExitCode, String> {
    let resolved_lock = lock_path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| mods_dir.join(DEFAULT_LOCKFILE_NAME));
    let expected = read_lockfile_json(&resolved_lock)?;
    let actual = build_lockfile(mods_dir, expected.game_build.as_deref(), false)?;
    let drifts = diff_lockfiles(&expected, &actual);
    let ok = drifts.is_empty() && expected.lock_digest == actual.lock_digest;

    let report = LockVerifyReport {
        schema: "fablex.lock-verify/1",
        mods_dir: mods_dir.display().to_string(),
        lockfile: resolved_lock.display().to_string(),
        ok,
        expected_digest: expected.lock_digest,
        actual_digest: actual.lock_digest,
        drifts,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else if report.ok {
        println!(
            "[OK] {} matches {} (digest {}...)",
            report.mods_dir,
            report.lockfile,
            short_digest(&report.actual_digest)
        );
    } else {
        println!(
            "[DRIFT] {} differs from {} ({} difference(s)):",
            report.mods_dir,
            report.lockfile,
            report.drifts.len()
        );
        print_drifts(&report.drifts);
    }

    Ok(if report.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

#[derive(Debug, Serialize)]
struct LockDiffReport {
    schema: &'static str,
    a: String,
    b: String,
    identical: bool,
    digest_a: String,
    digest_b: String,
    drifts: Vec<LockDrift>,
}

fn cmd_diff(a: &Path, b: &Path, json: bool) -> Result<ExitCode, String> {
    let lock_a = load_lockfile_or_dir(a)?;
    let lock_b = load_lockfile_or_dir(b)?;
    let drifts = diff_lockfiles(&lock_a, &lock_b);
    let identical = drifts.is_empty() && lock_a.lock_digest == lock_b.lock_digest;

    let report = LockDiffReport {
        schema: "fablex.lock-diff/1",
        a: a.display().to_string(),
        b: b.display().to_string(),
        identical,
        digest_a: lock_a.lock_digest,
        digest_b: lock_b.lock_digest,
        drifts,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else if report.identical {
        println!(
            "Lock states '{}' and '{}' are identical (digest {}...).",
            report.a,
            report.b,
            short_digest(&report.digest_a)
        );
    } else {
        println!(
            "Lock diff '{}' -> '{}' ({} difference(s)):",
            report.a,
            report.b,
            report.drifts.len()
        );
        print_drifts(&report.drifts);
    }

    Ok(ExitCode::SUCCESS)
}

fn print_drifts(drifts: &[LockDrift]) {
    for d in drifts {
        match d {
            LockDrift::MissingMod {
                mod_id,
                expected_version,
            } => println!("  - missing mod '{mod_id}' (expected v{expected_version})"),
            LockDrift::AddedMod { mod_id, version } => {
                println!("  + added mod '{mod_id}' (v{version})")
            }
            LockDrift::VersionChanged {
                mod_id,
                expected,
                actual,
            } => println!("  ~ mod '{mod_id}' version changed: v{expected} -> v{actual}"),
            LockDrift::ContentModified {
                mod_id,
                expected_tree_sha256,
                actual_tree_sha256,
            } => println!(
                "  ~ mod '{mod_id}' files modified ({}... -> {}...)",
                short_digest(expected_tree_sha256),
                short_digest(actual_tree_sha256)
            ),
            LockDrift::LoadOrderChanged { expected, actual } => println!(
                "  ~ load order changed:\n      expected: [{}]\n      actual:   [{}]",
                expected.join(", "),
                actual.join(", ")
            ),
            LockDrift::DisabledModsChanged { expected, actual } => {
                println!("  ~ disabled_mods changed: {:?} -> {:?}", expected, actual)
            }
            LockDrift::PipelineWinnersChanged { expected, actual } => println!(
                "  ~ pipeline_winners changed: {:?} -> {:?}",
                expected, actual
            ),
        }
    }
}
