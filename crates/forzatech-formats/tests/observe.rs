//! One positive fixture and one counterexample per observation reader. All generated.

use forzatech_formats::archive::{build_synthetic_zip, SyntheticZipEntry};
use forzatech_formats::observe::{
    canonical_selector, observe, safe_member_path, AttrFact, Budget, BxmlRule, DomainPrefix,
    Extraction, Fact, LanguagePrefix, Limits, Reason, Rules, Status,
};
use forzatech_formats::str_table::encode_lsb2_fixture;
use forzatech_formats::{BxmlDocument, BxmlNode, Endianness};

fn rules() -> Rules {
    Rules {
        domain: "quest".into(),
        domains: vec![DomainPrefix {
            prefix: "ui/".into(),
            domain: "ui".into(),
        }],
        bxml: vec![BxmlRule {
            tag: "Choice".into(),
            key: "id".into(),
            facts: vec![AttrFact {
                attr: "action".into(),
                predicate: "requests".into(),
                scope: None,
            }],
        }],
        languages: vec![LanguagePrefix {
            prefix: "loc/en/".into(),
            language: "en".into(),
        }],
    }
}

fn run(bytes: &[u8], path: &str) -> Vec<Extraction> {
    run_with(bytes, path, &Limits::default())
}

fn run_with(bytes: &[u8], path: &str, limits: &Limits) -> Vec<Extraction> {
    observe(
        bytes,
        path,
        &rules(),
        limits,
        &mut Budget::default(),
        &|| false,
    )
}

fn fact(subject: &str, predicate: &str, object: &str, scope: &str) -> Fact {
    Fact {
        subject: subject.into(),
        predicate: predicate.into(),
        object: object.into(),
        scope: scope.into(),
    }
}

fn dialogue() -> Vec<u8> {
    BxmlDocument::new(
        BxmlNode::new("Quest").with_child(
            BxmlNode::new("Choice")
                .with_attr("id", "choice.1")
                .with_attr("action", "action.go"),
        ),
    )
    .to_bytes()
    .unwrap()
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

fn entry<'a>(name: &'a str, method: u16, payload: &'a [u8]) -> SyntheticZipEntry<'a> {
    SyntheticZipEntry {
        name,
        method,
        general_purpose_flags: 0,
        payload,
        uncompressed_size: payload.len() as u64,
        crc32: crc32(payload),
    }
}

#[test]
fn bxml_rules_report_typed_facts_and_truncation_is_invalid() {
    let out = run(&dialogue(), "quest/dialogue.bxml");
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].status, Status::Supported);
    assert_eq!(
        out[0].facts,
        vec![
            fact("choice.1", "bxml.ancestry", "Quest", "quest"),
            fact("choice.1", "requests", "action.go", "quest"),
        ]
    );
    // Counterexample: the same structure cut short.
    let bytes = dialogue();
    let out = run(&bytes[..bytes.len() - 3], "quest/dialogue.bxml");
    assert_eq!(
        (out[0].reader, out[0].reason),
        ("bxml", Some(Reason::Malformed))
    );
    assert!(out[0].facts.is_empty());
    // Depth is bounded.
    let limits = Limits {
        depth: 1,
        ..Limits::default()
    };
    let out = run_with(&dialogue(), "quest/dialogue.bxml", &limits);
    assert_eq!(out[0].reason, Some(Reason::DepthLimit));
}

#[test]
fn string_tables_report_text_by_key_and_never_link_equal_text() {
    let en = encode_lsb2_fixture(Endianness::Little, &[(0x00AB, "ui.ok", "Go")]).unwrap();
    let out = run(&en, "loc/en/a.str");
    assert_eq!(
        out[0].facts,
        vec![fact("ui.ok", "display_text", "Go", "en")]
    );
    // Counterexample: identical text under another key stays a separate subject.
    let other = encode_lsb2_fixture(Endianness::Little, &[(0x00AC, "hud.go", "Go")]).unwrap();
    let out = run(&other, "ui/b.str");
    assert_eq!(
        out[0].facts,
        vec![fact("hud.go", "display_text", "Go", "und")]
    );
    assert_eq!(
        run(&en[..10], "loc/en/a.str")[0].reason,
        Some(Reason::Malformed)
    );
}

#[test]
fn sqlite_schema_is_reported_and_headerless_databases_are_unsupported() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("items.slt");
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);")
            .unwrap();
    }
    let bytes = std::fs::read(&path).unwrap();
    let out = run(&bytes, "db/items.slt");
    assert_eq!(out[0].reader, "slt");
    assert_eq!(
        out[0].facts,
        vec![
            fact("table.items", "slt.column", "id", "quest"),
            fact("table.items", "slt.column", "label", "quest"),
            fact("table.items", "slt.primary_key", "id", "quest"),
        ]
    );
    // Counterexample: no SQLite header (for example, encrypted). Detection is structural,
    // so the file name does not make it a database.
    let out = run(&[0x5A; 64], "db/items.slt");
    assert_eq!(out[0].status, Status::Unsupported);
    assert_eq!(out[0].reason, Some(Reason::UnsupportedFormat));
}

#[test]
fn archive_members_are_read_and_unsafe_members_are_refused_without_names() {
    let doc = dialogue();
    let inner = build_synthetic_zip(&[entry("a.bxml", 0, &doc)], "", false).unwrap();
    let zip = build_synthetic_zip(
        &[
            entry("quest/dialogue.bxml", 0, &doc),
            entry("../outside.bxml", 0, &doc),
            entry("C:/outside.bxml", 0, &doc),
            entry("locked.bxml", 22, &doc),
            entry("odd.bxml", 99, &doc),
            entry("inner.zip", 0, &inner),
        ],
        "",
        false,
    )
    .unwrap();
    let out = run(&zip, "pkg/quest.zip");
    let summary: Vec<_> = out
        .iter()
        .map(|e| (e.member.as_deref(), e.status, e.reason))
        .collect();
    assert_eq!(
        summary,
        vec![
            (Some("quest/dialogue.bxml"), Status::Supported, None),
            (None, Status::Invalid, Some(Reason::PathEscape)),
            (None, Status::Invalid, Some(Reason::PathEscape)),
            (
                Some("locked.bxml"),
                Status::Unsupported,
                Some(Reason::Encrypted)
            ),
            (
                Some("odd.bxml"),
                Status::Unsupported,
                Some(Reason::UnsupportedCompression)
            ),
            (
                Some("inner.zip"),
                Status::Unsupported,
                Some(Reason::NestedArchive)
            ),
        ]
    );
    assert_eq!(out[0].facts.len(), 2);
    for bad in ["../a", "/a", "a/../b", "a\\b", "C:/a", "a//b", "./a", ""] {
        assert_eq!(safe_member_path(bad, 32), None, "{bad}");
    }
    assert_eq!(
        safe_member_path("a/b.bxml", 32).as_deref(),
        Some("a/b.bxml")
    );
}

#[test]
fn budgets_limits_and_unknown_formats_yield_reason_codes() {
    let out = run(b"\x00\x01\x02\x03 unknown", "x.bin");
    assert_eq!(out[0].reason, Some(Reason::UnsupportedFormat));
    let small = Limits {
        input_bytes: 8,
        ..Limits::default()
    };
    assert_eq!(
        run_with(&dialogue(), "a", &small)[0].reason,
        Some(Reason::TooLarge)
    );
    let budget = Limits {
        total_bytes: 8,
        ..Limits::default()
    };
    assert_eq!(
        run_with(&dialogue(), "a", &budget)[0].reason,
        Some(Reason::ByteBudget)
    );
    let few = Limits {
        facts: 1,
        ..Limits::default()
    };
    assert_eq!(
        run_with(&dialogue(), "a", &few)[0].reason,
        Some(Reason::FactLimit)
    );
    let out = observe(
        &dialogue(),
        "a",
        &rules(),
        &Limits::default(),
        &mut Budget::default(),
        &|| true,
    );
    assert_eq!(out[0].reason, Some(Reason::Cancelled));
}

#[test]
fn rules_cannot_claim_native_bindings() {
    let mut r = rules();
    assert!(r.validate().is_ok());
    for predicate in ["routes_to", "calls", "reads", "writes"] {
        r.bxml[0].facts[0].predicate = predicate.into();
        assert!(r.validate().is_err(), "{predicate}");
    }
    r.bxml[0].facts[0].predicate = "uses_selector".into();
    assert!(r.validate().is_err(), "selector without a registry width");
    r.bxml[0].facts[0].scope = Some("quest_vm.u16".into());
    assert!(r.validate().is_ok());
}

#[test]
fn selectors_are_canonical_or_left_out_and_domains_follow_paths() {
    for (value, scope, want) in [
        ("0x2a", "quest_vm.u16", Some("0x002A")),
        ("0X002A", "quest_vm.u16", Some("0x002A")),
        ("42", "quest_vm.u16", Some("0x002A")),
        ("0x0000FF", "r.u8", Some("0xFF")),
        ("0xFFFFFFFFFFFFFFFF", "r.u64", Some("0xFFFFFFFFFFFFFFFF")),
        ("0x12345", "quest_vm.u16", None),
        ("65536", "quest_vm.u16", None),
        ("banana", "quest_vm.u16", None),
        ("0x", "quest_vm.u16", None),
        ("-1", "quest_vm.u16", None),
        ("0x2A", "u16", None),
        ("0x2A", "quest_vm.u12", None),
    ] {
        assert_eq!(
            canonical_selector(value, scope).as_deref(),
            want,
            "{value} {scope}"
        );
    }
    let mut r = rules();
    r.bxml[0].facts.push(AttrFact {
        attr: "selector".into(),
        predicate: "uses_selector".into(),
        scope: Some("quest_vm.u16".into()),
    });
    let doc = BxmlDocument::new(
        BxmlNode::new("Quest")
            .with_child(
                BxmlNode::new("Choice")
                    .with_attr("id", "choice.1")
                    .with_attr("selector", "42"),
            )
            .with_child(
                BxmlNode::new("Choice")
                    .with_attr("id", "choice.2")
                    .with_attr("selector", "0x12345"),
            ),
    )
    .to_bytes()
    .unwrap();
    let read = |path: &str| {
        observe(
            &doc,
            path,
            &r,
            &Limits::default(),
            &mut Budget::default(),
            &|| false,
        )
        .remove(0)
    };
    let out = read("quest/a.bxml");
    assert_eq!((out.status, out.bad_selectors), (Status::Supported, 1));
    assert!(out
        .facts
        .contains(&fact("choice.1", "uses_selector", "0x002A", "quest_vm.u16")));
    assert!(!out
        .facts
        .iter()
        .any(|f| f.subject == "choice.2" && f.predicate == "uses_selector"));
    assert_eq!(out.domain, "quest");
    let ui = read("ui/menu.bxml");
    assert_eq!(ui.domain, "ui");
    assert!(ui
        .facts
        .contains(&fact("choice.1", "bxml.ancestry", "Quest", "ui")));
    // A request's scope is always the file's domain.
    let mut bad = rules();
    bad.bxml[0].facts[0].scope = Some("other".into());
    assert!(bad.validate().is_err());
}

#[test]
fn keyless_strings_use_the_hash_at_the_table_width() {
    use forzatech_formats::{StrEncoding, StrEntry, StrFormatKind, StrTable};
    let table = StrTable {
        dialect: StrFormatKind::FstrUtf8,
        version: 1,
        entries: vec![StrEntry {
            key_hash: 0x2A,
            key: None,
            value: "Go".into(),
        }],
    };
    let bytes = table.to_bytes(StrEncoding::Utf8).unwrap();
    let out = run(&bytes, "loc/en/a.str");
    assert_eq!(
        out[0].facts,
        vec![fact("str.0x000000000000002A", "display_text", "Go", "en")]
    );
}
