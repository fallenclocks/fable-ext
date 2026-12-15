//! Offline projection of a pinned release onto an independently reviewed ID set.
//! The pinned scanner provides the SHRT reader but predates the package API.
use super::{sha256_hex, IdKind, IdTable, PeImage, Rva};
use fablex_addrlib::{shrt::ShrtTable, table::is_valid_sha256};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Status {
    Available,
    Held,
    Retired,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Symbol {
    key: String,
    id: u64,
    kind: IdKind,
    domain: String,
    contract_revision: u32,
    status: Status,
    owner: Option<String>,
    width: Option<u64>,
    record_sha256: Option<String>,
    contract_sha256: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: String,
    library: String,
    release: u32,
    parent_sha256: Option<String>,
    database_sha256: String,
    build: String,
    target: String,
    payload_sha256: String,
    symbols: Vec<Symbol>,
}

fn identifier(s: &str) -> bool {
    s.len() <= 128
        && s.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
}

impl Manifest {
    fn read(bytes: &[u8], pin: &str, library: &str) -> Result<Self, String> {
        if sha256_hex(bytes) != pin {
            return Err("manifest digest mismatch".into());
        }
        let m: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if m.schema != "sledgehammer.address-package/1"
            || m.target != "x86_64-pc-windows-msvc"
            || m.library != library
            || !identifier(library)
            || m.release == 0
            || (m.release == 1) != m.parent_sha256.is_none()
            || m.parent_sha256
                .as_deref()
                .is_some_and(|s| !is_valid_sha256(s))
            || !is_valid_sha256(&m.database_sha256)
            || !is_valid_sha256(&m.build)
            || !is_valid_sha256(&m.payload_sha256)
            || m.symbols.is_empty()
        {
            return Err("invalid package identity, target, release or digest".into());
        }
        let mut last = 0;
        let mut keys = BTreeSet::new();
        for s in &m.symbols {
            let field_ok = match (&s.owner, s.width) {
                (Some(owner), Some(1 | 2 | 4 | 8)) => {
                    s.kind == IdKind::FieldOffset && identifier(owner)
                }
                (None, None) => s.kind != IdKind::FieldOffset,
                _ => false,
            };
            if s.id <= last
                || !keys.insert(&s.key)
                || !identifier(&s.key)
                || !s.key.contains('.')
                || !identifier(&s.domain)
                || s.domain.len() > 64
                || s.domain.bytes().any(|b| b.is_ascii_uppercase())
                || !field_ok
                || s.contract_revision == 0
                || s.contract_sha256
                    .as_deref()
                    .is_some_and(|v| !is_valid_sha256(v))
                || s.record_sha256
                    .as_deref()
                    .is_some_and(|v| !is_valid_sha256(v))
                || (s.status == Status::Available && s.contract_sha256.is_none())
                || s.record_sha256.is_some()
                    != (matches!(s.kind, IdKind::Function | IdKind::Vtable)
                        && s.contract_sha256.is_some())
            {
                return Err("invalid symbol or public ID ordering".into());
            }
            last = s.id;
        }
        Ok(m)
    }

    fn check_parent(
        &self,
        bytes: Option<&[u8]>,
        table: &IdTable,
        previous: Option<&super::BuildEntry>,
        baseline: &BTreeMap<String, Option<Rva>>,
        mut reopenings: BTreeMap<String, String>,
    ) -> Result<(), String> {
        let parent = match (&self.parent_sha256, bytes) {
            (None, None)
                if previous.is_none()
                    && reopenings.is_empty()
                    && baseline.values().all(Option::is_some) =>
            {
                return Ok(())
            }
            (Some(pin), Some(bytes)) => Self::read(bytes, pin, &self.library)?,
            _ => return Err("supply --parent-manifest only for releases after the first".into()),
        };
        if parent.release.checked_add(1) != Some(self.release)
            || !table.builds.contains_key(&parent.build)
        {
            return Err("wrong previous release or missing baseline build".into());
        }
        if previous.is_some() != (parent.build == self.build) {
            return Err("same-build replacement requires its exact previous baseline".into());
        }
        // Use the pre-replacement record for a same-module release. A
        // partial prior selection must describe this parent, never an older
        // build that happens to have the same subset of available locations.
        let old = previous.unwrap_or(&table.builds[&parent.build]);
        let partial = baseline.values().any(Option::is_none);
        let mut known = 0;
        for p in &parent.symbols {
            if let Some(expected) = baseline.get(&p.key) {
                known += 1;
                let entry = &table.ids[&p.key];
                let available = p.status == Status::Available;
                if p.kind != entry.kind
                    || entry.field.as_ref().map(|f| &f.owner) != p.owner.as_ref()
                    || entry.field.as_ref().map(|f| f.value_type.size() as u64) != p.width
                    || old.held.contains(&p.key) == available
                    || old.offsets.contains_key(&p.key) != available
                    || (partial && old.offsets.get(&p.key) != expected.as_ref())
                {
                    return Err("stale parent baseline identity or disposition".into());
                }
            } else if p.status == Status::Available
                || (p.status == Status::Held && p.contract_sha256.is_some())
                || (table.ids.contains_key(&p.key)
                    && (previous.is_some() || p.status != Status::Held))
            {
                return Err("missing previous identity".into());
            }
        }
        if known != baseline.len() || (previous.is_some() && known != table.ids.len()) {
            return Err("inconsistent parent identity set".into());
        }
        let current: BTreeMap<_, _> = self.symbols.iter().map(|s| (s.id, s)).collect();
        for p in parent.symbols {
            let s = current.get(&p.id).ok_or("missing previous public ID")?;
            if p.status == Status::Held
                && s.status == Status::Available
                && reopenings.remove(&p.key) != self.parent_sha256
            {
                return Err("reopening requires acknowledgement of the exact parent hold".into());
            }
            if s.key != p.key
                || s.domain != p.domain
                || s.kind != p.kind
                || s.owner != p.owner
                || s.width != p.width
                || (p.status == Status::Retired && s.status != Status::Retired)
                || s.contract_revision < p.contract_revision
                || (s.status != Status::Available
                    && (s.contract_revision != p.contract_revision
                        || s.contract_sha256 != p.contract_sha256
                        || s.record_sha256 != p.record_sha256))
                || (p.contract_sha256.is_some()
                    && s.contract_sha256 != p.contract_sha256
                    && s.contract_revision == p.contract_revision)
            {
                return Err("incompatible package history".into());
            }
        }
        if !reopenings.is_empty() {
            return Err("unexpected reopening acknowledgement".into());
        }
        Ok(())
    }
}

pub(super) fn convert(
    super::preview::Reviewed {
        mut table,
        previous_build,
        mut replaced,
        baseline,
        contracts,
        reopenings,
    }: super::preview::Reviewed,
    exe: &[u8],
    library: &str,
    pin: &str,
    manifest: &[u8],
    payload: &[u8],
    parent: Option<&[u8]>,
) -> Result<Candidate, String> {
    let m = Manifest::read(manifest, pin, library)?;
    if table.game != "fable"
        || m.build != sha256_hex(exe)
        || m.payload_sha256 != sha256_hex(payload)
    {
        return Err("wrong game, executable or payload digest".into());
    }
    m.check_parent(
        parent,
        &table,
        previous_build.as_ref(),
        &baseline,
        reopenings,
    )?;
    let image = PeImage::from_file_bytes(exe).map_err(|e| e.to_string())?;
    let raw = ShrtTable::parse(payload.into()).map_err(|e| e.to_string())?;
    let count = m.symbols.len();
    if super::digest_hex(raw.build()) != m.build
        || raw.table_version() != m.release
        || raw.id_base() != 1
        || raw.id_count() != count
        || raw.entries().count() != count
        || raw.names().count() != count
    {
        return Err("wrong SHRT build, release or size".into());
    }
    let build = table
        .builds
        .get_mut(&m.build)
        .ok_or("no independent review for this build")?;
    let mut slots = BTreeSet::new();
    let mut domains = BTreeSet::new();
    let mut mapped = 0;
    for s in &m.symbols {
        let (slot, e) = raw.find(&s.key).ok_or("missing package key")?;
        domains.insert(&s.domain);
        let withheld = s.status != Status::Available;
        if !slots.insert(slot)
            || e.kind != s.kind
            || e.domain.and_then(|i| raw.domain(i)) != Some(&s.domain)
            || e.hook.is_some()
            || e.prologue.is_some()
            || e.icf_shared
            || e.quarantined != withheld
            || (withheld && e.value != 0)
        {
            return Err(format!("{}: inconsistent or unsupported SHRT entry", s.key));
        }
        let Some(id) = table.ids.get(&s.key) else {
            if s.status == Status::Retired
                || (s.status == Status::Held && s.contract_sha256.is_none())
            {
                continue;
            }
            return Err(format!("{}: no Fable approval", s.key));
        };
        mapped += 1;
        if id.kind != s.kind
            || id.field.as_ref().map(|f| &f.owner) != s.owner.as_ref()
            || id.field.as_ref().map(|f| f.value_type.size() as u64) != s.width
        {
            return Err(format!("{}: incompatible Fable type", s.key));
        }
        if withheld {
            if let Some(original) = replaced.remove(&s.key) {
                table.ids.insert(s.key.clone(), original);
            } else if !baseline.contains_key(&s.key) {
                return Err("cannot introduce a new declaration from a withheld approval".into());
            }
            build.offsets.remove(&s.key);
            build.held.insert(s.key.clone());
        } else {
            let (revision, digest) = contracts.get(&s.key).ok_or("missing reviewed contract")?;
            if *revision != s.contract_revision || Some(digest) != s.contract_sha256.as_ref() {
                return Err(format!("{}: reviewed contract mismatch", s.key));
            }
            if build.offsets.get(&s.key) != Some(&Rva(e.value)) || build.held.contains(&s.key) {
                return Err(format!(
                    "{}: reviewed offset absent, held or different",
                    s.key
                ));
            }
            id.kind.check(&image, Rva(e.value))?;
        }
    }
    if mapped == 0 || mapped != table.ids.len() || domains.len() != raw.domain_count() {
        return Err("incomplete Fable coverage or extra domains".into());
    }
    // Review may already have withheld a key before package projection.
    let new_hold = build.held.iter().any(|key| {
        !previous_build
            .as_ref()
            .is_some_and(|old| old.held.contains(key))
    });
    if let Some(old) = previous_build {
        if old.held == build.held && old.offsets == build.offsets {
            return Err("repeated same-build candidate".into());
        }
        build.exe_version = old.exe_version;
        build.steam_build_id = old.steam_build_id;
    }
    if new_hold {
        table.table_version = table
            .table_version
            .checked_add(1)
            .ok_or("table version exhausted")?;
    }
    // Definitions are shared by every build. A new locator must not silently
    // authorize an older build through signature or cache fallback.
    for key in table.ids.keys().filter(|key| !baseline.contains_key(*key)) {
        for (digest, historical) in &mut table.builds {
            if digest != &m.build {
                historical.held.insert(key.clone());
            }
        }
    }
    table.validate().map_err(|e| e.to_string())?;
    Ok(Candidate {
        table,
        manifest: m,
        pin: pin.to_owned(),
    })
}

pub(super) struct Candidate {
    table: IdTable,
    manifest: Manifest,
    pin: String,
}

impl Candidate {
    pub(super) fn render(&self, summary: bool) -> Result<String, String> {
        let text = self.table.to_json().map_err(|e| e.to_string())?;
        if !summary {
            return Ok(text);
        }
        let current = &self.table.builds[&self.manifest.build];
        let entries: Vec<_> = self
            .table
            .ids
            .iter()
            .map(|(key, id)| {
                let status = if current.held.contains(key) {
                    "held"
                } else {
                    "available"
                };
                serde_json::json!({"key":key,"kind":id.kind,"status":status})
            })
            .collect();
        let report = serde_json::json!({
            "schema":"sledgehammer.framework-preview/1",
            "framework":"fable-ext",
            "library":self.manifest.library,
            "build":self.manifest.build,
            "release":self.manifest.release,
            "manifest_sha256":self.pin,
            "candidate_sha256":sha256_hex(text.as_bytes()),
            "table_revision":self.table.table_version,
            "min_reader":if self.table.builds.values().any(|b| !b.held.is_empty()) { 2 } else { 1 },
            "entries":entries
        });
        Ok(format!("{report}\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reject_tampering_and_wrong_release_metadata() {
        let digest = "a".repeat(64);
        let manifest = json!({
            "schema":"sledgehammer.address-package/1", "library":"demo.health",
            "release":1,"parent_sha256":null,"database_sha256":digest,
            "build":digest,"target":"x86_64-pc-windows-msvc","payload_sha256":digest,
            "symbols":[{"key":"health.value","id":75,"kind":"field_offset","domain":"stats",
                "contract_revision":1,"status":"available","owner":"Health","width":4,
                "record_sha256":null,"contract_sha256":digest}]
        });
        let valid = |m: &serde_json::Value| {
            let bytes = serde_json::to_vec(m).unwrap();
            Manifest::read(&bytes, &sha256_hex(&bytes), "demo.health").is_ok()
        };
        assert!(valid(&manifest));
        let original = serde_json::to_vec(&manifest).unwrap();
        let mut tampered = original.clone();
        tampered.push(b' ');
        assert!(Manifest::read(&tampered, &sha256_hex(&original), "demo.health").is_err());
        for (field, value) in [
            ("release", json!(2)),
            ("library", json!("other.game")),
            ("schema", json!("sledgehammer.address-package/2")),
            ("target", json!("arm64")),
            ("payload_sha256", json!("bad")),
            ("extra", json!(true)),
        ] {
            let mut bad = manifest.clone();
            bad[field] = value;
            assert!(!valid(&bad), "{field}");
        }
        for (field, value) in [
            ("width", json!(3)),
            ("owner", json!(null)),
            ("id", json!(0)),
            ("domain", json!("invalid/domain")),
            ("contract_revision", json!(0)),
            ("contract_sha256", json!(null)),
        ] {
            let mut bad = manifest.clone();
            bad["symbols"][0][field] = value;
            assert!(!valid(&bad), "{field}");
        }
    }
}
