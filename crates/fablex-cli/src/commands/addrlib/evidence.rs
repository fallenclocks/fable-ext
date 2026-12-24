//! Offline release checks bind a human review to exact inputs. They cannot attest
//! to execution on a player's machine. The reviewed merge is the trust boundary.
use super::{
    parse_table, read, readiness, sha256_hex, verify_report_bytes, IdKind, IdTable, PeImage,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs, io::Write, path::Path};

const SCHEMA: &str = "fablex.address-evidence/1";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Trials {
    total: u32,
    confirmed: u32,
    held: u32,
    ambiguous: u32,
    missed: u32,
    false_acceptances: u32,
}

impl Trials {
    fn validate(&self) -> Result<(), String> {
        let total: u64 = [
            self.confirmed,
            self.held,
            self.ambiguous,
            self.missed,
            self.false_acceptances,
        ]
        .into_iter()
        .map(u64::from)
        .sum();
        if total != u64::from(self.total) {
            return Err(
                "Trial total must include every outcome exactly once, including failures.".into(),
            );
        }
        if self.false_acceptances != 0 {
            return Err(
                "False acceptances block release. Correct the bindings and repeat the review."
                    .into(),
            );
        }
        if (self.confirmed as usize) < readiness::REQUIRED.len() {
            return Err(
                "Independently confirm at least the three required lifecycle bindings.".into(),
            );
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    schema: String,
    exe_sha256: String,
    table_digest: String,
    canary_digest: String,
    verified_lifecycle: Vec<String>,
    reviewed_semantics: bool,
    trials: Trials,
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", sha256_hex(bytes))
}

fn live_canary(
    path: &Path,
    table: &IdTable,
    bytes: &[u8],
    report: &[u8],
    sha: &str,
) -> Result<(), String> {
    #[derive(Deserialize)]
    struct Provenance {
        origin: String,
    }
    let provenance: Provenance = serde_json::from_slice(report)
        .map_err(|e| format!("Expected explicit live canary origin: {e}"))?;
    if provenance.origin == "stand_in" {
        return Err(
            "Release requires a live canary. This one ran in a stand-in program, not in Fable."
                .into(),
        );
    }
    if provenance.origin != "live" {
        return Err(
            "Release requires a live canary. Mock runs are for offline verification only.".into(),
        );
    }
    let checked = verify_report_bytes(path, table, bytes, report, Some(sha))?;
    let mut ids = BTreeSet::new();
    if checked.checks.iter().any(|row| !ids.insert(&row.id)) {
        return Err("Duplicate canary check ID.".into());
    }
    Ok(())
}

// serde map deserialization normally keeps the last value of repeated keys.
// Check the dynamic ID, build and offset maps before parsing the typed table.
fn release_table(path: &Path, bytes: &[u8]) -> Result<IdTable, String> {
    use serde::de::{Error, IgnoredAny, MapAccess, Visitor};
    use std::marker::PhantomData;
    struct Unique<T>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Deserialize<'de> for Unique<T> {
        fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
            de.deserialize_map(Self(PhantomData))
        }
    }
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Unique<T> {
        type Value = Self;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a map with unique keys")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self, A::Error> {
            let mut seen = BTreeSet::new();
            while let Some(key) = map.next_key::<String>()? {
                if !seen.insert(key) {
                    return Err(A::Error::custom("duplicate table key"));
                }
                map.next_value::<T>()?;
            }
            Ok(self)
        }
    }
    #[derive(Deserialize)]
    struct BuildKeys {
        #[serde(rename = "offsets")]
        _offsets: Option<Unique<IgnoredAny>>,
    }
    #[derive(Deserialize)]
    struct TableKeys {
        #[serde(rename = "ids")]
        _ids: Unique<IgnoredAny>,
        #[serde(rename = "builds")]
        _builds: Option<Unique<BuildKeys>>,
        #[serde(rename = "module_builds")]
        _module_builds: Option<Unique<Unique<BuildKeys>>>,
    }
    serde_json::from_slice::<TableKeys>(bytes).map_err(|e| format!("Invalid table keys: {e}"))?;
    let table = parse_table(path, bytes)?;
    if table.game != "fable" {
        return Err("Release evidence requires a table for game 'fable'.".into());
    }
    Ok(table)
}

pub(super) fn record(
    path: &Path,
    exe: &Path,
    report: &Path,
    trials: &Path,
    reviewed: bool,
    out: &Path,
) -> Result<(), String> {
    if !reviewed {
        return Err(
            "Review lifecycle semantics and trial outcomes before using --reviewed-semantics."
                .into(),
        );
    }
    let bytes = read(path)?;
    let table = release_table(path, &bytes)?;
    let binary = read(exe)?;
    let sha = sha256_hex(&binary);
    let image = PeImage::from_file_bytes(&binary).map_err(|e| e.to_string())?;
    let verified_lifecycle = readiness::verified_ids(&table, &image, &sha)?;
    let canary = read(report)?;
    live_canary(path, &table, &bytes, &canary, &sha)?;
    let trials: Trials =
        serde_json::from_slice(&read(trials)?).map_err(|e| format!("Invalid trial counts: {e}"))?;
    trials.validate()?;
    let evidence = Evidence {
        schema: SCHEMA.into(),
        exe_sha256: sha.clone(),
        table_digest: digest(&bytes),
        canary_digest: digest(&canary),
        verified_lifecycle,
        reviewed_semantics: reviewed,
        trials,
    };
    let text = serde_json::to_string_pretty(&evidence).map_err(|e| e.to_string())?;
    let mut file =
        fs::File::create_new(out).map_err(|e| format!("Cannot create new evidence file: {e}"))?;
    writeln!(file, "{text}").map_err(|e| e.to_string())?;
    println!(
        "Recorded reviewed evidence for {sha}. Include it as {sha}.json in the release review."
    );
    Ok(())
}

fn check_directory(dir: &Path, table: &IdTable) -> Result<(), String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && table.builds.is_empty() => {
            return Ok(())
        }
        Err(e) => return Err(format!("Cannot read {}: {e}", dir.display())),
    };
    let mut seen = BTreeSet::new();
    for item in entries {
        let item = item.map_err(|e| e.to_string())?;
        let name = item
            .file_name()
            .into_string()
            .map_err(|_| "Invalid report filename")?;
        let sha = name
            .strip_suffix(".json")
            .ok_or("Expected only <exe_sha256>.json files")?;
        if !table.builds.contains_key(sha)
            || !item.file_type().map_err(|e| e.to_string())?.is_file()
            || !seen.insert(sha.to_owned())
        {
            return Err(format!("Unexpected or duplicate release file: {name}"));
        }
    }
    for sha in table.builds.keys() {
        if !seen.contains(sha) {
            return Err(format!("Missing {sha}.json in {}", dir.display()));
        }
    }
    Ok(())
}

pub(super) fn verify(path: &Path, canaries: &Path, evidence: &Path) -> Result<(), String> {
    let bytes = read(path)?;
    let table = release_table(path, &bytes)?;
    check_directory(canaries, &table)?;
    check_directory(evidence, &table)?;
    if table.builds.is_empty() {
        if !table.ids.is_empty() {
            return Err("Only an empty bootstrap table can ship without supported builds.".into());
        }
        println!("Preview only. No supported builds.");
        return Ok(());
    }
    if table.ids.contains_key("recon.sample_function") {
        return Err("Remove recon.sample_function before release.".into());
    }
    let unchecked = table.written_fields_without_cross_check();
    if !unchecked.is_empty() {
        return Err(format!(
            "Fields that mods can write need two different signatures: {}. Add one with addrlib find --field --also.",
            unchecked.join(", ")
        ));
    }
    let table_digest = digest(&bytes);
    for (sha, build) in &table.builds {
        let name = format!("{sha}.json");
        let canary = read(&canaries.join(&name))?;
        live_canary(path, &table, &bytes, &canary, sha).map_err(|e| format!("{sha}: {e}"))?;
        let record: Evidence = serde_json::from_slice(&read(&evidence.join(name))?)
            .map_err(|e| format!("{sha}: invalid evidence: {e}"))?;
        if record.schema != SCHEMA
            || &record.exe_sha256 != sha
            || record.table_digest != table_digest
            || record.canary_digest != digest(&canary)
            || !record.reviewed_semantics
            || record.verified_lifecycle != readiness::REQUIRED
        {
            return Err(format!(
                "{sha}: stale or incomplete review. Repeat record-evidence on the exact build."
            ));
        }
        record
            .trials
            .validate()
            .map_err(|e| format!("{sha}: {e}"))?;
        let mut starts = BTreeSet::new();
        for id in readiness::REQUIRED {
            let valid = table
                .ids
                .get(id)
                .is_some_and(|entry| entry.kind == IdKind::Function)
                && !build.held.contains(id)
                && build
                    .offsets
                    .get(id)
                    .is_some_and(|rva| rva.0 != 0 && starts.insert(rva.0));
            if !valid {
                return Err(format!("{sha}: invalid required binding {id}"));
            }
        }
        if table
            .ids
            .get("game.update")
            .is_some_and(|entry| entry.kind == IdKind::Function)
            && build
                .offsets
                .get("game.update")
                .is_some_and(|rva| starts.contains(&rva.0))
        {
            return Err(format!(
                "{sha}: game.update aliases a required lifecycle function"
            ));
        }
        let t = record.trials;
        println!("{sha}: {} trials, {} confirmed, {} held, {} ambiguous, {} missed, {} false acceptances.",
            t.total, t.confirmed, t.held, t.ambiguous, t.missed, t.false_acceptances);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bootstrap_needs_no_reports_and_claims_no_builds() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("preview.json");
        fs::write(&path, IdTable::new("fable").to_json().unwrap()).unwrap();
        verify(
            &path,
            &root.path().join("canary"),
            &root.path().join("evidence"),
        )
        .unwrap();
    }

    #[test]
    fn wrong_game_cannot_ship_as_an_empty_preview() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("other.json");
        fs::write(&path, IdTable::new("fixture").to_json().unwrap()).unwrap();
        let err = verify(
            &path,
            &root.path().join("canary"),
            &root.path().join("evidence"),
        )
        .unwrap_err();
        assert!(err.contains("game 'fable'"), "{err}");
    }

    #[test]
    fn duplicate_release_keys_are_rejected_before_map_normalization() {
        for input in [
            r#"{"ids":{"a.b":{},"a.b":{}}}"#,
            r#"{"ids":{},"builds":{"a":{},"a":{}}}"#,
            r#"{"ids":{},"builds":{"a":{"offsets":{"a.b":1,"a.b":2}}}}"#,
        ] {
            let err = release_table(Path::new("candidate.json"), input.as_bytes()).unwrap_err();
            assert!(err.contains("duplicate table key"), "{err}");
        }
    }
}
