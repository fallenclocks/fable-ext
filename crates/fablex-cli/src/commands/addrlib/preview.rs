//! Offline consistency check for local Sledgehammer exports. Digests detect
//! mismatched inputs but cannot authenticate a reviewer or certify a native ABI.
use super::{sha256_hex, BuildEntry, IdEntry, IdKind, IdTable, PeImage, Rva, Signature};
use fablex_addrlib::{table::is_valid_sha256, FieldSpec};
use fablex_bridge_api::ValueType;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bundle {
    schema: String,
    build: String,
    revision: String,
    selection_sha256: String,
    review_sha256: String,
    candidates: Vec<Candidate>,
    approved: Vec<Decision>,
    rejected: Vec<Rejection>,
    diff: BTreeMap<String, String>,
    attempted: usize,
    review_only: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rejection {
    id: String,
    reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    schema: u32,
    build: String,
    revision: String,
    entries: Vec<Candidate>,
    #[serde(default)]
    previous: Vec<Prior>,
}

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Prior {
    id: String,
    kind: IdKind,
    expected: u32,
    contract_revision: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    schema: u32,
    selection_sha256: String,
    decisions: Vec<Decision>,
}

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Decision {
    #[serde(default, deserialize_with = "reopening_digest")]
    reopens_parent_sha256: Option<String>,
    id: String,
    contract_revision: u32,
    decision: String,
    reviewer: String,
    basis: String,
    rationale: String,
    alternatives: String,
    reviewed: Option<Value>,
}

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Candidate {
    id: String,
    kind: IdKind,
    expected: u32,
    signatures: Vec<Signature>,
    #[serde(default)]
    aliases: Vec<String>,
    owner: Option<String>,
    scalar: Option<ValueType>,
    proposal: Option<Proposal>,
    proposed: Option<Value>,
}

// Normalize optional defaults emitted by the exporter before comparing the
// original selection to the bundle. No proposal metadata enters the ID table.
#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Proposal {
    subject: String,
    status: String,
    label: Option<String>,
    signature: Option<String>,
    alternative: Option<String>,
    next_check: Option<String>,
    #[serde(default)]
    support: Vec<String>,
    #[serde(default)]
    against: Vec<String>,
    #[serde(default)]
    fields: Vec<String>,
    #[serde(default)]
    tags: Vec<String>,
}

// Only an omitted field means no acknowledgement. An explicit null is invalid.
fn reopening_digest<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<String>, D::Error> {
    let digest = String::deserialize(input)?;
    if !is_valid_sha256(&digest) {
        return Err(serde::de::Error::custom(
            "expected lowercase SHA-256 in reopens_parent_sha256",
        ));
    }
    Ok(Some(digest))
}

fn parse<T: serde::de::DeserializeOwned>(src: &[u8]) -> Result<T, String> {
    serde_json::from_slice(src).map_err(|e| e.to_string())
}

impl Proposal {
    // Admit only the two reviewed instance shapes exercised by the rehearsal.
    // Any broader ABI support needs its own adapter and evidence.
    fn supports(&self, abi: &Value) -> bool {
        use serde_json::json;
        let Some(owner) = abi["receiver"]["instance"].as_str() else {
            return false;
        };
        if self.status != "inferred_role"
            || owner.trim().is_empty()
            || self.label.as_ref().is_none_or(|l| l.trim().is_empty())
            || self.fields.is_empty()
            || !self
                .fields
                .iter()
                .all(|f| f.split_once('+').is_some_and(|(o, _)| o == owner))
        {
            return false;
        }
        let (args, transport, effect) = match self.signature.as_deref() {
            Some("fn(ptr, ptr)") => (
                json!(["ptr", "ptr"]),
                json!({"output":{"index":1,"value":"f32"}}),
                "read_only",
            ),
            Some("fn(ptr, u32)") => (json!(["ptr", "u32"]), json!({"direct":"void"}), "write"),
            _ => return false,
        };
        *abi == json!({"receiver":{"instance":owner},"parameters":args,"return_transport":transport,
            "lifetime":"call","thread":"main","phase":"update","error_path":"infallible","state_effect":effect})
    }
}

impl Candidate {
    fn entry(&self, decision: &Decision, build: &str) -> Result<IdEntry, String> {
        if matches!(
            self.id.as_str(),
            "game.world_loaded" | "game.save_game" | "game.load_game"
        ) {
            // v1 reviews do not establish completion or lifecycle path semantics.
            return Err("reserved lifecycle contract requires a separate review".into());
        }
        if decision.decision != "approve"
            || decision.contract_revision == 0
            || !matches!(
                decision.basis.as_str(),
                "independent_fixture" | "independent_review"
            )
            || [
                &decision.reviewer,
                &decision.rationale,
                &decision.alternatives,
            ]
            .iter()
            .any(|s| s.trim().is_empty())
            || decision.reviewed != self.proposed
            || !(1..=16).contains(&self.signatures.len())
        {
            return Err(format!("{}: incomplete or conflicting review", self.id));
        }
        match (&self.proposal, &self.proposed, self.kind) {
            (Some(p), Some(abi), IdKind::Function)
                if p.subject == format!("{build}+0x{:X}", self.expected)
                    && !p.support.is_empty()
                    && p.against.is_empty()
                    && p.supports(abi) => {}
            (None, None, kind) if kind != IdKind::Function => {}
            _ => return Err(format!("{}: invalid EXE proposal or contract", self.id)),
        }
        let field = match (&self.owner, self.scalar, self.kind) {
            (Some(owner), Some(value_type), IdKind::FieldOffset) => Some(FieldSpec {
                owner: owner.clone(),
                value_type,
            }),
            (None, None, kind) if kind != IdKind::FieldOffset => None,
            _ => return Err("inconsistent field metadata".into()),
        };
        Ok(IdEntry {
            kind: self.kind,
            description: String::new(),
            signatures: self.signatures.clone(),
            path_arg: None,
            field,
        })
    }
}

#[derive(Debug)]
pub(super) struct Reviewed {
    pub(super) table: IdTable,
    pub(super) baseline: BTreeMap<String, Option<Rva>>,
    pub(super) replaced: BTreeMap<String, IdEntry>,
    pub(super) previous_build: Option<BuildEntry>,
    pub(super) reopenings: BTreeMap<String, String>,
    pub(super) contracts: BTreeMap<String, (u32, String)>,
}

pub(super) fn convert(
    table: IdTable,
    exe: &[u8],
    bundle: &[u8],
    selection: &[u8],
    review: &[u8],
) -> Result<Reviewed, String> {
    verify(table, exe, bundle, selection, review, false)
}

pub(super) fn verify(
    table: IdTable,
    exe: &[u8],
    bundle: &[u8],
    selection: &[u8],
    review: &[u8],
    package_mode: bool,
) -> Result<Reviewed, String> {
    verify_batches(
        table,
        exe,
        vec![batch(bundle, selection, review)?],
        package_mode,
    )
}

pub(super) struct Batch(Bundle, Selection, Review);

pub(super) fn batch(bundle: &[u8], selection: &[u8], review: &[u8]) -> Result<Batch, String> {
    let b: Bundle = parse(bundle)?;
    let s: Selection = parse(selection)?;
    let r: Review = parse(review)?;
    if b.schema != "sledgehammer.review-candidates/1"
        || s.schema != 1
        || r.schema != 1
        || !b.review_only
        || s.build != b.build
        || !is_valid_sha256(&b.revision)
        || b.revision != s.revision
        || b.selection_sha256 != sha256_hex(selection)
        || r.selection_sha256 != b.selection_sha256
        || b.review_sha256 != sha256_hex(review)
    {
        return Err(
            "wrong schema, game, build, revision or input digest, or build already listed".into(),
        );
    }
    Ok(Batch(b, s, r))
}

pub(super) fn verify_batches(
    mut table: IdTable,
    exe: &[u8],
    batches: Vec<Batch>,
    package_mode: bool,
) -> Result<Reviewed, String> {
    let build = sha256_hex(exe);
    if batches.iter().any(|batch| batch.0.build != build) {
        return Err("executable input digest does not match reviewed build".into());
    }
    if table.game != "fable"
        || (!package_mode && table.builds.contains_key(&build))
        || batches.is_empty()
    {
        return Err("wrong game, empty review or build already listed".into());
    }
    let grouped = batches.len() > 1;
    let mut old = BTreeMap::new();
    let mut all = BTreeSet::new();
    for Batch(b, s, r) in &batches {
        if b.revision != batches[0].0.revision {
            return Err("inconsistent review revision".into());
        }
        let mut local = BTreeSet::new();
        let selected: BTreeSet<_> = s.entries.iter().map(|c| &c.id).collect();
        let decisions: BTreeSet<_> = r.decisions.iter().map(|d| &d.id).collect();
        if (!package_mode && !b.rejected.is_empty())
            || !(1..=256).contains(&b.attempted)
            || selected.len() != b.attempted
            || s.entries.len() != b.attempted
            || selected.iter().any(|id| !all.insert(*id))
            || (grouped && decisions != selected)
            || b.candidates.len() + b.rejected.len() != b.attempted
            || b.approved.len() != b.candidates.len()
            || decisions.len() != r.decisions.len()
            || !decisions.is_subset(&selected)
        {
            return Err("incomplete or conflicting review identities".into());
        }
        for prior in &s.previous {
            if !local.insert(&prior.id)
                || old.insert(&prior.id, prior).is_some_and(|p| p != prior)
                || (!selected.contains(&prior.id)
                    && b.diff.get(&prior.id).map(String::as_str) != Some("unselected"))
                || prior.contract_revision == 0
                || table
                    .ids
                    .get(&prior.id)
                    .is_none_or(|e| e.kind != prior.kind)
            {
                return Err("invalid baseline ID or kind".into());
            }
        }
        if b.diff.len() != selected.union(&local).count() {
            return Err("inconsistent batch diff coverage".into());
        }
    }
    // One historical build must account for the whole prior selection.
    if (!package_mode && old.len() != table.ids.len())
        || (!old.is_empty()
            && !table.builds.values().any(|build| {
                old.values()
                    .all(|p| build.offsets.get(&p.id) == Some(&Rva(p.expected)))
            }))
    {
        return Err("previous selection does not match a baseline build".into());
    }
    // A missing previous location is provisional until package projection
    // confirms a matching hold in the exact parent manifest and build.
    let baseline: BTreeMap<_, _> = table
        .ids
        .keys()
        .map(|id| (id.clone(), old.get(id).map(|p| Rva(p.expected))))
        .collect();
    // A withheld baseline declaration has no approved contract or current
    // location. Package projection must reject it if offered as available.
    let mut held = BTreeSet::new();
    let image = PeImage::from_file_bytes(exe).map_err(|e| e.to_string())?;
    let mut offsets = BTreeMap::new();
    let mut addresses = BTreeSet::new();
    let mut replaced = BTreeMap::new();
    let mut contracts = BTreeMap::new();
    let mut reopenings = BTreeMap::new();
    for Batch(b, s, r) in &batches {
        for decision in &r.decisions {
            if let Some(pin) = &decision.reopens_parent_sha256 {
                if !package_mode || !b.approved.contains(decision) {
                    return Err("unexpected or invalid reopening acknowledgement".into());
                }
                reopenings.insert(decision.id.clone(), pin.clone());
            }
        }
        for rejected in &b.rejected {
            let id = &rejected.id;
            let prior = table.ids.get(id).ok_or("unknown withheld ID")?;
            old.remove(id);
            if rejected.reason.trim().is_empty()
                || b.diff.get(id).map(String::as_str) != Some("withheld")
                || !s
                    .entries
                    .iter()
                    .any(|c| &c.id == id && c.kind == prior.kind)
                || b.candidates.iter().any(|c| &c.id == id)
                || (r.decisions.iter().any(|d| &d.id == id)
                    == (rejected.reason == "no review decision"))
            {
                return Err("inconsistent withheld review".into());
            }
            if !held.insert(id.clone()) {
                return Err("duplicate withheld ID".into());
            }
        }
        for c in &b.candidates {
            let id = &c.id;
            let Some(d) = b.approved.iter().find(|d| &d.id == id) else {
                return Err("missing approval".into());
            };
            if !s.entries.contains(c)
                || !r.decisions.contains(d)
                || offsets.insert(id.clone(), Rva(c.expected)).is_some()
                || (c.kind != IdKind::FieldOffset && !addresses.insert(c.expected))
            {
                return Err("duplicate, merged or changed candidate or approval".into());
            }
            let mut entry = c.entry(d, &b.build)?;
            // Match the compact tuple used by the package compiler, including nested
            // ABI keys when another dependency enables serde_json/preserve_order.
            let mut contract = serde_json::json!([c.kind, c.owner, c.scalar, d.reviewed]);
            contract.sort_all_objects();
            let bytes = serde_json::to_vec(&contract).map_err(|e| e.to_string())?;
            contracts.insert(id.clone(), (d.contract_revision, sha256_hex(&bytes)));
            if let Some(baseline) = table.ids.get(id) {
                if baseline.kind != c.kind
                    || baseline.field != entry.field
                    || baseline.path_arg.is_some()
                {
                    return Err("incompatible baseline contract".into());
                }
                entry.description.clone_from(&baseline.description);
            }
            let change = if let Some(p) = old.remove(id) {
                if p.contract_revision > d.contract_revision {
                    return Err("baseline revision regressed".into());
                }
                if !s.previous.iter().any(|prior| &prior.id == id) {
                    "added"
                } else if p.expected != c.expected {
                    "moved"
                } else if p.contract_revision != d.contract_revision {
                    "contract_changed"
                } else {
                    "same_location"
                }
            } else {
                "added"
            };
            if b.diff.get(id).map(String::as_str) != Some(change) {
                return Err("inconsistent review diff".into());
            }
            if let Some(prior) = table.ids.insert(id.clone(), entry) {
                replaced.insert(id.clone(), prior);
            }
        }
    }
    if !old.is_empty() {
        return Err("missing review for an existing ID".into());
    }
    table.table_version = table
        .table_version
        .checked_add(1)
        .ok_or("table version exhausted")?;
    let previous_build = table.builds.insert(
        build,
        BuildEntry {
            exe_version: String::new(),
            steam_build_id: None,
            offsets,
            held,
        },
    );
    table.validate().map_err(|e| e.to_string())?;
    // A stored address or the first successful fallback can mask a conflict.
    let vtables: BTreeSet<_> = fablex_addrlib::enumerate_classes(&image, 1)
        .into_iter()
        .flat_map(|c| c.vtables)
        .map(|v| v.rva)
        .collect();
    for c in batches.iter().flat_map(|batch| &batch.0.candidates) {
        let expected = Rva(c.expected);
        let valid = match c.kind {
            IdKind::Function => image.function_start(c.expected) == Some(expected),
            IdKind::Data => !image.is_code(c.expected.into()) && !vtables.contains(&expected),
            IdKind::Vtable => vtables.contains(&expected),
            IdKind::FieldOffset => matches!(
                c.scalar,
                Some(ValueType::U8 | ValueType::U16 | ValueType::U32 | ValueType::U64)
            ),
        };
        if !valid {
            return Err(format!("{}: unsupported target shape", c.id));
        }
        for sig in &c.signatures {
            let actual = sig.resolve(&image).map_err(|e| e.to_string())?;
            c.kind.check(&image, actual)?;
            if actual.0 != c.expected {
                return Err(format!("{}: locator disagreement", c.id));
            }
        }
    }
    Ok(Reviewed {
        replaced,
        baseline,
        reopenings,
        table,
        contracts,
        previous_build,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fablex_addrlib::testing::{sample_game, sample_table_json};
    use serde_json::json;

    fn fixture(id: &str) -> (Vec<u8>, Value, Vec<u8>, Vec<u8>) {
        let sample = sample_game(0, false, false);
        let exe = sample.builder.build_file();
        let build = sha256_hex(&exe);
        let table = IdTable::from_json(sample_table_json()).unwrap();
        let source = "world.player_singleton";
        let entry = json!({"id":id, "kind":"data",
            "expected":sample.expected.iter().find(|e|e.0 == source).unwrap().1,
            "signatures":table.ids[source].signatures});
        let decision = json!({"id":id,"reviewer":"fixture","contract_revision":1,
            "decision":"approve","basis":"independent_fixture","rationale":"known data slot",
            "alternatives":"checked neighboring data"});
        let revision = "a".repeat(64);
        let selection = json!({"schema":1,"build":build,"revision":revision,"entries":[entry]})
            .to_string()
            .into_bytes();
        let hash = sha256_hex(&selection);
        let review = json!({"schema":1,"selection_sha256":hash,"decisions":[decision]})
            .to_string()
            .into_bytes();
        let bundle = json!({"schema":"sledgehammer.review-candidates/1","build":build,
            "revision":revision,"selection_sha256":hash,"review_sha256":sha256_hex(&review),
            "attempted":1,"review_only":true,"candidates":[entry],"approved":[decision],
            "rejected":[],"diff":{(id):"added"}});
        (exe, bundle, selection, review)
    }

    #[test]
    fn an_agreed_but_unsupported_contract_is_still_unavailable() {
        let mut p: Proposal = serde_json::from_value(json!({
            "subject":"fixture", "label":"ReadHealth", "status":"inferred_role",
            "signature":"fn(ptr, ptr)", "fields":["Health+0x20:u32"]
        }))
        .unwrap();
        let abi = json!({"receiver":{"instance":"Health"}, "parameters":["ptr","ptr"],
            "return_transport":{"output":{"index":1,"value":"f32"}}, "lifetime":"call",
            "thread":"main", "phase":"update", "error_path":"infallible", "state_effect":"read_only"});
        assert!(p.supports(&abi));
        for (key, invalid) in [
            ("receiver", json!(false)),
            ("receiver", json!({"instance":"Inventory"})),
            ("return_transport", json!({"direct":"f32"})),
            ("state_effect", json!("write")),
            ("parameters", json!(["ptr"])),
            ("module", json!("other")),
        ] {
            let mut bad = abi.clone();
            bad[key] = invalid;
            assert!(!p.supports(&bad), "{key}");
        }
        p.status = "unknown".into();
        assert!(!p.supports(&abi));
    }

    #[test]
    fn verifies_inputs_and_refuses_replay() {
        let (exe, b, s, r) = fixture("fixture.player");
        let bundle = b.to_string();
        let run =
            |t: IdTable, exe: &[u8], s: &[u8], r: &[u8]| convert(t, exe, bundle.as_bytes(), s, r);
        let empty = IdTable::new("fable");
        let result = run(empty.clone(), &exe, &s, &r).unwrap().table;
        assert_eq!(result.table_version, 2);
        assert_eq!(result.builds[&sha256_hex(&exe)].offsets.len(), 1);
        assert!(run(result, &exe, &s, &r).is_err());
        let mut stale = exe.clone();
        stale.push(0);
        assert!(run(empty.clone(), &stale, &s, &r).is_err());
        assert!(run(empty.clone(), &exe, &[&s[..], b" "].concat(), &r).is_err());
        assert!(run(empty.clone(), &exe, &s, &[&r[..], b" "].concat()).is_err());
        let mut full = empty;
        full.table_version = u32::MAX;
        assert!(run(full, &exe, &s, &r).is_err());
    }

    #[test]
    fn withholds_changed_unsupported_and_incomplete_reviews() {
        let (exe, b, s, r) = fixture("fixture.player");
        for (key, bad) in [
            ("/candidates/0/expected", json!(42)),
            ("/approved/0/contract_revision", json!(2)),
            ("/rejected", json!([{"id":"fixture.other"}])),
            ("/attempted", json!(0)),
            ("/review_only", json!(false)),
            ("/diff/fixture.player", json!("withheld")),
            ("/candidates", json!([])),
            ("/approved", json!([])),
        ] {
            let mut altered = b.clone();
            *altered.pointer_mut(key).unwrap() = bad;
            assert!(
                convert(
                    IdTable::new("fable"),
                    &exe,
                    altered.to_string().as_bytes(),
                    &s,
                    &r
                )
                .is_err(),
                "{key}"
            );
        }
        for id in ["game.world_loaded", "game.save_game", "game.load_game"] {
            let (exe, b, s, r) = fixture(id);
            let err = convert(
                IdTable::new("fable"),
                &exe,
                b.to_string().as_bytes(),
                &s,
                &r,
            )
            .unwrap_err();
            assert!(err.contains("lifecycle"));
        }
    }
}
