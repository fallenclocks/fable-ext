//! Asset breaker: mount-time format validation and post-crash per-file strike isolation (`F-72`).
//!
//! Two halves protect the player from corrupt or crash-inducing mod assets:
//!
//! 1. **Mount-time check**: before mounting an asset override, [`validate_override_source`]
//!    verifies that the file's content matches its claimed ForzaTech extension via
//!    [`forzatech_bridge::vfs::validate_asset_magic`]. Mismatched files are refused (the game
//!    falls back to its own file) and the owning mod receives an `AssetRefused` fault.
//! 2. **Post-crash strikes**: on the next boot, [`AssetStrikes::ingest_crash_reports`] reads
//!    unprocessed `causal.json` summaries from `_runtime/crash_reports/` (inside
//!    `crash_report_*.zip` or standalone `causal.json` files). Any mounted override file
//!    served within [`RECENT_SERVE_WINDOW_US`] (2 seconds) before the crash gets a strike in
//!    `_runtime/asset_strikes.json`, keyed by the file's BLAKE3 digest. Three consecutive
//!    crashing sessions disable that single file with a `"suspected"` notice while keeping the
//!    rest of the mod active. Updating the file changes its digest and clears its strikes.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use fablex_bridge_api::OverrideSource;
use serde::{Deserialize, Serialize};

use crate::content_cache::blake3_hex;
use crate::notices::{NoticeQueue, NoticeSeverity};

/// Schema identifier for `_runtime/asset_strikes.json`.
pub const ASSET_STRIKES_SCHEMA: &str = "fablex.asset-strikes/1";
/// Relative path under `FableExtMods/` for the persisted strike ledger.
pub const ASSET_STRIKES_REL: &str = "_runtime/asset_strikes.json";
/// Consecutive crashing sessions before a single file is disabled.
pub const ASSET_STRIKE_THRESHOLD: u32 = 3;
/// Window before a crash during which a served asset is correlated as a suspect (2 seconds).
pub const RECENT_SERVE_WINDOW_US: u64 = 2_000_000;

/// One tracked asset file in `_runtime/asset_strikes.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetStrikeEntry {
    /// Owning mod identifier.
    pub mod_id: String,
    /// Normalized virtual path (`data/...`).
    pub vpath: String,
    /// BLAKE3 digest of the asset bytes that accumulated these strikes.
    pub digest: String,
    /// Consecutive crashing sessions where this file was served within 2 seconds of the crash.
    pub consecutive_crashes: u32,
    /// `true` once `consecutive_crashes >= ASSET_STRIKE_THRESHOLD`.
    pub disabled: bool,
    /// Most recent crash bundle name that added a strike.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_bundle: Option<String>,
}

/// Persisted strike ledger stored at `_runtime/asset_strikes.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetStrikes {
    /// Must equal [`ASSET_STRIKES_SCHEMA`].
    pub schema: String,
    /// Crash report bundle filenames already ingested (prevents double-counting across boots).
    #[serde(default)]
    pub processed_bundles: BTreeSet<String>,
    /// Per-file strike records keyed by normalized lowercase forward-slash `vpath`.
    #[serde(default)]
    pub files: BTreeMap<String, AssetStrikeEntry>,
}

impl Default for AssetStrikes {
    fn default() -> Self {
        Self {
            schema: ASSET_STRIKES_SCHEMA.to_owned(),
            processed_bundles: BTreeSet::new(),
            files: BTreeMap::new(),
        }
    }
}

/// One candidate asset layer checked at mount time.
#[derive(Debug, Clone)]
pub struct AssetCandidate {
    /// Owning mod ID.
    pub mod_id: String,
    /// Virtual path (`data/...`).
    pub vpath: String,
    /// Current BLAKE3 digest of the asset bytes.
    pub digest: String,
}

/// Report of mount-time and strike-based refusals for one boot.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BreakerOutcome {
    /// `(mod_id, vpath, reason)` for files refused due to format mismatch (`AssetRefused`).
    pub format_refused: Vec<(String, String, String)>,
    /// `(mod_id, vpath, consecutive_crashes)` for files skipped because they hit 3 crash strikes.
    pub strike_disabled: Vec<(String, String, u32)>,
    /// Newly ingested crash bundle names.
    pub ingested_bundles: Vec<String>,
}

/// Normalizes a virtual path or Windows backslash site key into lowercase forward-slash form.
#[must_use]
pub fn normalize_asset_key(vpath: &str) -> String {
    vpath
        .trim()
        .trim_start_matches(['/', '\\'])
        .replace('\\', "/")
        .to_ascii_lowercase()
}

/// Computes the BLAKE3 digest of an [`OverrideSource`] without loading whole files into RAM.
pub fn digest_override_source(source: &OverrideSource) -> Result<String, String> {
    match source {
        OverrideSource::FilePath(p) => crate::content_cache::blake3_file_hex(p)
            .map_err(|e| format!("read override '{}': {e}", p.display())),
        OverrideSource::InMemory { bytes, .. } => Ok(blake3_hex(bytes)),
    }
}

/// Validates an [`OverrideSource`] against its claimed ForzaTech format at mount time
/// using `[vfs] strict_format_check` policy.
pub fn validate_override_source_with_policy(
    vpath: &str,
    source: &OverrideSource,
    strict_format_check: bool,
) -> Result<forzatech_bridge::vfs::AssetValidation, String> {
    match source {
        OverrideSource::FilePath(p) => {
            forzatech_bridge::vfs::validate_asset_file_format_with_policy(
                vpath,
                p,
                strict_format_check,
            )
        }
        OverrideSource::InMemory { bytes, .. } => {
            forzatech_bridge::vfs::validate_asset_magic_with_policy(
                vpath,
                bytes,
                strict_format_check,
            )
        }
    }
}

/// Validates an [`OverrideSource`] against its claimed ForzaTech format at mount time.
pub fn validate_override_source(vpath: &str, source: &OverrideSource) -> Result<(), String> {
    validate_override_source_with_policy(vpath, source, false).map(|_| ())
}

impl AssetStrikes {
    /// Path to `_runtime/asset_strikes.json` inside `mods_dir`.
    #[must_use]
    pub fn file_path(mods_dir: &Path) -> PathBuf {
        mods_dir.join("_runtime").join("asset_strikes.json")
    }

    /// Loads `_runtime/asset_strikes.json`, returning an empty ledger when absent or unreadable.
    #[must_use]
    pub fn load(mods_dir: &Path) -> Self {
        let path = Self::file_path(mods_dir);
        fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Self>(&raw).ok())
            .filter(|s| s.schema == ASSET_STRIKES_SCHEMA)
            .unwrap_or_default()
    }

    /// Writes `_runtime/asset_strikes.json` atomically (best-effort temp+rename).
    pub fn save(&self, mods_dir: &Path) -> std::io::Result<()> {
        let path = Self::file_path(mods_dir);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, bytes)?;
        if fs::rename(&tmp, &path).is_err() {
            let _ = fs::remove_file(&path);
            fs::rename(&tmp, &path)?;
        }
        Ok(())
    }

    /// Deletes `_runtime/asset_strikes.json` (`fablex doctor --reset-asset-strikes`).
    pub fn reset(mods_dir: &Path) -> std::io::Result<bool> {
        let path = Self::file_path(mods_dir);
        if path.is_file() {
            fs::remove_file(&path)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Scans `mods_dir/_runtime/crash_reports/` for unprocessed `causal.json` reports
    /// (both inside `crash_report_*.zip` and standalone `*.causal.json` / `causal.json`)
    /// and applies strikes to any candidate asset served within 2 seconds of a crash.
    ///
    /// If a file's digest has changed since its recorded strikes, its old strikes are cleared.
    pub fn ingest_crash_reports(
        &mut self,
        mods_dir: &Path,
        candidates: &[AssetCandidate],
        notices: Option<&NoticeQueue>,
    ) -> Vec<String> {
        let by_key: BTreeMap<String, &AssetCandidate> = candidates
            .iter()
            .map(|c| (normalize_asset_key(&c.vpath), c))
            .collect();

        // Clear stale strikes whenever a file's BLAKE3 digest changed (mod author updated it).
        self.files.retain(|key, entry| {
            by_key
                .get(key)
                .is_none_or(|cand| cand.digest == entry.digest)
        });

        let crash_dir = mods_dir.join("_runtime").join("crash_reports");
        let Ok(rd) = fs::read_dir(&crash_dir) else {
            return Vec::new();
        };
        let mut entries: Vec<(String, PathBuf)> = rd
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_owned();
                let path = e.path();
                let interesting = path.is_file()
                    && ((name.starts_with("crash_report_") && name.ends_with(".zip"))
                        || name == "causal.json"
                        || name.ends_with(".causal.json"));
                interesting.then_some((name, path))
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));

        let mut ingested = Vec::new();
        for (bundle_name, path) in entries {
            if self.processed_bundles.contains(&bundle_name) {
                continue;
            }
            let Some(causal_text) = read_causal_json(&path) else {
                continue;
            };
            self.processed_bundles.insert(bundle_name.clone());
            ingested.push(bundle_name.clone());
            let recent_sites = extract_recent_vfs_sites(&causal_text, RECENT_SERVE_WINDOW_US);
            for site in recent_sites {
                let key = normalize_asset_key(&site);
                let Some(cand) = by_key.get(&key) else {
                    continue;
                };
                let rec = self
                    .files
                    .entry(key.clone())
                    .or_insert_with(|| AssetStrikeEntry {
                        mod_id: cand.mod_id.clone(),
                        vpath: cand.vpath.clone(),
                        digest: cand.digest.clone(),
                        consecutive_crashes: 0,
                        disabled: false,
                        last_bundle: None,
                    });
                if rec.digest != cand.digest {
                    rec.digest = cand.digest.clone();
                    rec.mod_id = cand.mod_id.clone();
                    rec.consecutive_crashes = 0;
                    rec.disabled = false;
                }
                rec.consecutive_crashes = rec.consecutive_crashes.saturating_add(1);
                rec.last_bundle = Some(bundle_name.clone());
                let became_disabled =
                    !rec.disabled && rec.consecutive_crashes >= ASSET_STRIKE_THRESHOLD;
                if became_disabled {
                    rec.disabled = true;
                    if let Some(q) = notices {
                        q.push(
                            "FX-W431",
                            Some(rec.mod_id.clone()),
                            NoticeSeverity::Warn,
                            format!(
                                "Disabled suspected asset '{}' from mod '{}' after {} consecutive crashes",
                                rec.vpath, rec.mod_id, rec.consecutive_crashes
                            ),
                            0,
                        );
                    }
                }
            }
        }
        ingested
    }

    /// Returns `true` when `vpath` with current `digest` is disabled by crash strikes.
    #[must_use]
    pub fn is_disabled(&self, vpath: &str, current_digest: &str) -> Option<&AssetStrikeEntry> {
        let key = normalize_asset_key(vpath);
        let entry = self.files.get(&key)?;
        (entry.disabled && entry.digest == current_digest).then_some(entry)
    }

    /// Resets consecutive crash streaks for non-disabled files after a clean session shutdown.
    pub fn record_clean_session(&mut self) {
        for entry in self.files.values_mut() {
            if !entry.disabled {
                entry.consecutive_crashes = 0;
            }
        }
    }
}

fn read_causal_json(path: &Path) -> Option<String> {
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
    {
        return fs::read_to_string(path).ok();
    }
    let file = fs::File::open(path).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;
    let mut entry = archive.by_name("causal.json").ok()?;
    let mut buf = String::new();
    entry.read_to_string(&mut buf).ok()?;
    Some(buf)
}

/// Extracts every `vfs_serve` site path recorded within `window_us` before `fault.t_us`
/// from a `fablex.causal-summary/1` JSON document.
#[must_use]
pub fn extract_recent_vfs_sites(causal_json: &str, window_us: u64) -> BTreeSet<String> {
    let mut sites = BTreeSet::new();
    let Ok(val) = serde_json::from_str::<serde_json::Value>(causal_json) else {
        return sites;
    };
    let fault_t_us = val
        .get("fault")
        .and_then(|f| f.get("t_us"))
        .and_then(serde_json::Value::as_u64);

    if let Some(suspects) = val.get("suspects").and_then(serde_json::Value::as_array) {
        for s in suspects {
            let boundary = s.get("boundary").and_then(serde_json::Value::as_str);
            let age_us = s.get("age_us").and_then(serde_json::Value::as_u64);
            if boundary == Some("vfs_serve") && age_us.is_none_or(|a| a <= window_us) {
                if let Some(site) = s.get("site").and_then(serde_json::Value::as_str) {
                    if !site.is_empty() {
                        sites.insert(site.to_owned());
                    }
                }
            }
        }
    }
    if let Some(threads) = val.get("threads").and_then(serde_json::Value::as_array) {
        for t in threads {
            if let Some(last) = t.get("last").and_then(serde_json::Value::as_array) {
                for ev in last {
                    if ev.get("boundary").and_then(serde_json::Value::as_str) != Some("vfs_serve") {
                        continue;
                    }
                    let within = match (
                        fault_t_us,
                        ev.get("t_us").and_then(serde_json::Value::as_u64),
                    ) {
                        (Some(ft), Some(et)) => ft.saturating_sub(et) <= window_us,
                        _ => true,
                    };
                    if within {
                        if let Some(site) = ev.get("site").and_then(serde_json::Value::as_str) {
                            if !site.is_empty() {
                                sites.insert(site.to_owned());
                            }
                        }
                    }
                }
            }
        }
    }
    sites
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_crash_causal(mods_dir: &Path, bundle: &str, vpath: &str, age_us: u64) {
        let dir = mods_dir.join("_runtime").join("crash_reports");
        fs::create_dir_all(&dir).unwrap();
        let fault_t: u64 = 5_000_000;
        let ev_t = fault_t.saturating_sub(age_us);
        let causal = serde_json::json!({
            "schema": "fablex.causal-summary/1",
            "fault": {
                "exception_code": "0xC0000005",
                "address": "0x140001000",
                "module": "Fable.exe",
                "thread_id": 1,
                "frame": 42,
                "t_us": fault_t
            },
            "suspects": [
                {
                    "mod_id": "bad_mesh_mod",
                    "link": "recent",
                    "boundary": "vfs_serve",
                    "site": vpath,
                    "age_us": age_us
                }
            ],
            "threads": [
                {
                    "thread_id": 1,
                    "open": [],
                    "last": [
                        {
                            "seq": 1,
                            "dir": "point",
                            "boundary": "vfs_serve",
                            "mod_id": "bad_mesh_mod",
                            "site": vpath,
                            "frame": 42,
                            "t_us": ev_t
                        }
                    ]
                }
            ]
        });
        fs::write(
            dir.join(format!("{bundle}.causal.json")),
            serde_json::to_vec_pretty(&causal).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn mount_time_format_check_refuses_mismatched_extension() {
        let bad_bxml = OverrideSource::in_memory(&b"NOT_BXML_GARBAGE"[..]);
        let err = validate_override_source("data/items.bxml", &bad_bxml)
            .expect_err("mismatched .bxml magic must be refused");
        assert!(err.contains("data/items.bxml"), "{err}");

        let ok_bxml = OverrideSource::in_memory(&b"BXML\x01\x00\x00\x00"[..]);
        assert_eq!(
            validate_override_source_with_policy("data/items.bxml", &ok_bxml, true),
            Ok(forzatech_bridge::vfs::AssetValidation::Valid)
        );

        // Newer BXML container version byte (v5) and encrypted TFIT .slt warn when
        // strict_format_check = false, and refuse when strict_format_check = true.
        let future_bxml = OverrideSource::in_memory(&b"BXML\x05\x00\x00\x00"[..]);
        assert!(matches!(
            validate_override_source_with_policy("data/items.bxml", &future_bxml, false),
            Ok(forzatech_bridge::vfs::AssetValidation::Warn(_))
        ));
        assert!(
            validate_override_source_with_policy("data/items.bxml", &future_bxml, true).is_err()
        );

        let encrypted_slt = OverrideSource::in_memory(&[0xAA; 32][..]);
        assert!(matches!(
            validate_override_source_with_policy("data/db/items.slt", &encrypted_slt, false),
            Ok(forzatech_bridge::vfs::AssetValidation::Warn(_))
        ));
        assert!(
            validate_override_source_with_policy("data/db/items.slt", &encrypted_slt, true)
                .is_err()
        );

        let unknown_ext = OverrideSource::in_memory(&b"anything"[..]);
        assert!(validate_override_source("data/readme.txt", &unknown_ext).is_ok());
    }

    #[test]
    fn three_crashing_sessions_disable_only_suspected_file_and_new_digest_clears_it() {
        let tmp = tempfile::tempdir().unwrap();
        let mods_dir = tmp.path();
        let notices = NoticeQueue::new();

        let bad_digest = blake3_hex(b"bad-mesh-v1");
        let good_digest = blake3_hex(b"good-mesh-v1");
        let candidates = vec![
            AssetCandidate {
                mod_id: "bad_mesh_mod".into(),
                vpath: "media/characters/bad.modelbin".into(),
                digest: bad_digest.clone(),
            },
            AssetCandidate {
                mod_id: "bad_mesh_mod".into(),
                vpath: "media/characters/good.modelbin".into(),
                digest: good_digest.clone(),
            },
        ];

        // 3 consecutive crashing sessions after serving `bad.modelbin` within 2s.
        for i in 1..=3 {
            write_crash_causal(
                mods_dir,
                &format!("crash_00{i}"),
                r"media\characters\bad.modelbin",
                250_000,
            );
            let mut strikes = AssetStrikes::load(mods_dir);
            strikes.ingest_crash_reports(mods_dir, &candidates, Some(&notices));
            strikes.save(mods_dir).unwrap();
        }

        // Boot 4: only `bad.modelbin` is disabled; `good.modelbin` from the same mod stays active!
        let strikes = AssetStrikes::load(mods_dir);
        let disabled = strikes
            .is_disabled("media/characters/bad.modelbin", &bad_digest)
            .expect("bad.modelbin must be disabled on boot 4");
        assert_eq!(disabled.consecutive_crashes, 3);
        assert!(
            strikes
                .is_disabled("media/characters/good.modelbin", &good_digest)
                .is_none(),
            "other files in the same mod must remain enabled"
        );
        assert!(
            notices
                .history()
                .iter()
                .any(|n| n.message.contains("suspected") && n.message.contains("bad.modelbin")),
            "notice must use 'suspected' wording"
        );

        // Author updates the file (new digest) -> strikes clear automatically!
        let fixed_digest = blake3_hex(b"fixed-mesh-v2");
        let updated = vec![AssetCandidate {
            mod_id: "bad_mesh_mod".into(),
            vpath: "media/characters/bad.modelbin".into(),
            digest: fixed_digest.clone(),
        }];
        let mut strikes = AssetStrikes::load(mods_dir);
        strikes.ingest_crash_reports(mods_dir, &updated, Some(&notices));
        assert!(strikes
            .is_disabled("media/characters/bad.modelbin", &fixed_digest)
            .is_none());
        assert!(strikes.files.is_empty());
    }
}
