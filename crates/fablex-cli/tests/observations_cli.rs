//! `fablex observations`: the exporter reproduces the shared synthetic exchange that
//! Sledgehammer's importer also tests, refuses unsafe input with reason codes, and never
//! prints game content. Every input here is generated; nothing comes from a game.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use fablex_cli::commands::observations::{check_exchange, to_bytes};
use forzatech_formats::archive::{build_synthetic_zip, SyntheticZipEntry};
use forzatech_formats::str_table::encode_lsb2_fixture;
use forzatech_formats::{BxmlDocument, BxmlNode, Endianness};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

/// The same file is committed in Sledgehammer at
/// `crates/sledgehammer-discover/tests/fixtures/exchange-example.json`.
const EXAMPLE: &str = include_str!("fixtures/observations/exchange-example.json");
/// SHA-256 of the example with `\r` removed. Pinned in both repositories; change both together.
const EXAMPLE_SHA256: &str = "2f16af378f531c244e252b8761d07a14594f9a656b5a95a3a6d5bfe3fec57159";

/// Strings that occur only inside generated inputs. None may reach the terminal.
const PRIVATE: &[&str] = &[
    "choice.",
    "action.",
    "record.entry",
    "Advance",
    "Avancer",
    "journal",
    "quest.zip",
    "dialogue",
    "escape.bxml",
    "str.advance",
    "0x002",
];

fn fablex(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fablex"))
        .args(args)
        .output()
        .expect("run fablex")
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

fn stored<'a>(name: &'a str, payload: &'a [u8]) -> SyntheticZipEntry<'a> {
    SyntheticZipEntry {
        name,
        method: 0,
        general_purpose_flags: 0,
        payload,
        uncompressed_size: payload.len() as u64,
        crc32: crc32(payload),
    }
}

fn bxml(root: BxmlNode) -> Vec<u8> {
    BxmlDocument::new(root).to_bytes().expect("bxml")
}

fn choice(id: &str, action: &str) -> BxmlNode {
    BxmlNode::new("Choice")
        .with_attr("id", id)
        .with_attr("action", action)
}

const RULES: &str = r#"{
  "domain": "quest",
  "domains": [{"prefix": "ui/", "domain": "ui"}],
  "bxml": [
    {"tag": "Choice", "key": "id", "facts": [
      {"attr": "action", "predicate": "requests"},
      {"attr": "text", "predicate": "labelled_by"}
    ]},
    {"tag": "Action", "key": "id", "facts": [
      {"attr": "selector", "predicate": "uses_selector", "scope": "quest_vm.u16"},
      {"attr": "record", "predicate": "content_only"}
    ]}
  ],
  "languages": [
    {"prefix": "loc/en/", "language": "en"},
    {"prefix": "loc/fr/", "language": "fr"}
  ]
}"#;

/// A generated installation: a quest package with dialogue and actions, two languages,
/// an unrelated UI string with the same English words, an unknown binary, and archive
/// members that must be refused.
fn install(dir: &Path) -> (PathBuf, PathBuf) {
    let root = dir.join("game");
    for sub in ["quest", "loc/en", "loc/fr", "ui", "data"] {
        fs::create_dir_all(root.join(sub)).unwrap();
    }
    let exe = root.join("Game.exe");
    fs::write(&exe, b"MZ generated build A").unwrap();
    let dialogue = bxml(
        BxmlNode::new("Quest").with_child(
            BxmlNode::new("Dialogue")
                .with_child(choice("choice.7", "action.advance").with_attr("text", "str.advance"))
                .with_child(choice("choice.8", "action.missing"))
                .with_child(choice("choice.9", "action.preview"))
                .with_child(choice("choice.10", "action.read_entry")),
        ),
    );
    let actions = bxml(
        BxmlNode::new("Actions")
            .with_child(
                BxmlNode::new("Action")
                    .with_attr("id", "action.advance")
                    .with_attr("selector", "0x002A")
                    .with_attr("fallback", "action.missing"),
            )
            .with_child(
                BxmlNode::new("Action")
                    .with_attr("id", "action.missing")
                    .with_attr("selector", "0x002B"),
            )
            .with_child(
                BxmlNode::new("Action")
                    .with_attr("id", "action.preview")
                    .with_attr("selector", "0x002C"),
            )
            .with_child(
                BxmlNode::new("Action")
                    .with_attr("id", "action.read_entry")
                    .with_attr("record", "record.entry.7"),
            )
            // Not a number that fits the registry width: left out and counted.
            .with_child(
                BxmlNode::new("Action")
                    .with_attr("id", "action.wide")
                    .with_attr("selector", "0x12345"),
            ),
    );
    let escape = bxml(BxmlNode::new("Action").with_attr("id", "action.escape"));
    let inner = build_synthetic_zip(&[stored("x.bxml", &escape)], "", false).unwrap();
    let mut locked = stored("locked.bxml", &escape);
    locked.method = 22;
    let package = build_synthetic_zip(
        &[
            stored("actions.bxml", &actions),
            stored("dialogue.bxml", &dialogue),
            stored("../escape.bxml", &escape),
            stored("/abs/escape.bxml", &escape),
            locked,
            stored("inner.zip", &inner),
        ],
        "",
        false,
    )
    .unwrap();
    fs::write(root.join("quest/quest.zip"), package).unwrap();
    let lsb2 = |key: &str, text: &str| {
        encode_lsb2_fixture(Endianness::Little, &[(0x1111, key, text)]).unwrap()
    };
    fs::write(
        root.join("loc/en/strings.str"),
        lsb2("str.advance", "Advance"),
    )
    .unwrap();
    fs::write(
        root.join("loc/fr/strings.str"),
        lsb2("str.advance", "Avancer"),
    )
    .unwrap();
    fs::write(root.join("ui/journal.str"), lsb2("journal.page", "Advance")).unwrap();
    fs::write(
        root.join("data/blob.bin"),
        b"\x01\x02\x03\x04 not a known format",
    )
    .unwrap();
    fs::write(dir.join("rules.json"), RULES).unwrap();
    (root, exe)
}

fn assert_private(output: &Output) {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    for word in PRIVATE {
        assert!(!text.contains(word), "terminal output leaked {word:?}");
    }
}

fn example_digest() -> String {
    Sha256::digest(EXAMPLE.replace('\r', "").as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn export_reproduces_the_shared_example_and_prints_only_counts() {
    let dir = TempDir::new().unwrap();
    let (root, exe) = install(dir.path());
    let out = dir.path().join("exchange.json");
    let rules = dir.path().join("rules.json");
    let output = fablex(&[
        "observations",
        "export",
        root.to_str().unwrap(),
        "--exe",
        exe.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--rules",
        rules.to_str().unwrap(),
        "--json",
    ]);
    assert!(output.status.success(), "{output:?}");
    assert_private(&output);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["schema"], "fablex.observations-report/1");
    assert_eq!(report["files"], 5);
    assert_eq!(
        report["reasons"],
        json!({"bad_selector": 1, "encrypted": 1, "nested_archive": 1, "path_escape": 2,
               "unsupported_format": 1})
    );
    assert_eq!(report["statuses"]["supported"], 5);

    let produced = fs::read_to_string(&out).unwrap();
    if std::env::var_os("FABLEX_BLESS").is_some() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/observations/exchange-example.json");
        fs::write(path, &produced).unwrap();
        return;
    }
    assert_eq!(
        produced,
        EXAMPLE.replace('\r', ""),
        "regenerate with FABLEX_BLESS=1"
    );
    assert_eq!(
        example_digest(),
        EXAMPLE_SHA256,
        "update the pin in both repositories"
    );

    let doc: Value = serde_json::from_str(&produced).unwrap();
    assert_eq!(doc["schema"], "sledgehammer.observations/1.1");
    let text = produced.as_str();
    // Refused members are absent; adapters never assert native bindings.
    for absent in [
        "escape",
        "locked",
        "inner.zip",
        "routes_to",
        "\"calls\"",
        "\"writes\"",
    ] {
        assert!(!text.contains(absent), "{absent}");
    }
    // Both quest members share the package digest, so a consumer can join them.
    let members: Vec<_> = doc["sources"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["member"].is_string())
        .map(|s| s["sha256"].clone())
        .collect();
    assert_eq!(members.len(), 2);
    assert_eq!(members[0], members[1]);
}

#[test]
fn check_consumes_the_example_and_rejects_unknown_versions_with_codes() {
    let doc = check_exchange(EXAMPLE.as_bytes()).unwrap();
    assert!(doc.sources.iter().all(|s| s.kind == "content"));
    let reparsed = String::from_utf8(to_bytes(&doc).unwrap()).unwrap();
    assert_eq!(reparsed, EXAMPLE.replace('\r', ""));

    let base: Value = serde_json::from_str(EXAMPLE).unwrap();
    let refuse = |edit: &dyn Fn(&mut Value)| {
        let mut v = base.clone();
        edit(&mut v);
        check_exchange(v.to_string().as_bytes()).unwrap_err().code
    };
    assert_eq!(
        refuse(&|v| v["schema"] = json!("sledgehammer.observations/2")),
        "unsupported_major"
    );
    assert_eq!(
        refuse(&|v| v["schema"] = json!("sledgehammer.observations/1.2")),
        "unsupported_minor"
    );
    assert_eq!(
        refuse(&|v| v["schema"] = json!("other/1")),
        "unsupported_schema"
    );
    assert_eq!(
        refuse(&|v| v["schema"] = json!("sledgehammer.observations/1")),
        "member_needs_1_1"
    );
    assert_eq!(refuse(&|v| v["fixture"] = json!(true)), "fixture");
    assert_eq!(
        refuse(&|v| v["sources"][0]["member"] = json!("../x.bxml")),
        "path_escape"
    );
    assert_eq!(
        refuse(&|v| v["sources"][0]["locator"] = json!("C:/game/x")),
        "unsafe_source"
    );
    assert_eq!(
        refuse(&|v| v["records"][0]["source"] = json!("nope")),
        "dangling_source"
    );
    assert_eq!(
        refuse(&|v| v["records"][0]["predicate"] = json!("routes_to")),
        "native_from_content"
    );
    assert_eq!(refuse(&|v| v["extra"] = json!(1)), "malformed");
    let first = |v: &mut Value, predicate: &str, field: &str, value: Value| {
        let rows = v["records"].as_array_mut().unwrap();
        let row = rows
            .iter_mut()
            .find(|r| r["predicate"] == predicate)
            .unwrap();
        row[field] = value;
    };
    assert_eq!(
        refuse(&|v| first(v, "uses_selector", "object", json!("42"))),
        "bad_selector"
    );
    assert_eq!(
        refuse(&|v| first(v, "uses_selector", "object", json!("0x12345"))),
        "bad_selector"
    );
    assert_eq!(
        refuse(&|v| first(v, "requests", "scope", json!("ui"))),
        "scope_not_domain"
    );
    assert_eq!(
        refuse(&|v| {
            let row = v["records"][0].clone();
            let rows = v["records"].as_array_mut().unwrap();
            for i in 0..65_536 {
                let mut r = row.clone();
                r["id"] = json!(format!("x{i}"));
                rows.push(r);
            }
        }),
        "exchange_too_large"
    );

    let dir = TempDir::new().unwrap();
    let file = dir.path().join("x.json");
    let mut v = base.clone();
    v["schema"] = json!("sledgehammer.observations/9");
    fs::write(&file, v.to_string()).unwrap();
    let output = fablex(&["observations", "check", file.to_str().unwrap()]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unsupported_major"));
    fs::write(&file, EXAMPLE).unwrap();
    let output = fablex(&["observations", "check", file.to_str().unwrap(), "--json"]);
    assert!(output.status.success(), "{output:?}");
    assert_private(&output);
}

#[test]
fn export_refuses_to_write_inside_the_game_folder() {
    let dir = TempDir::new().unwrap();
    let (root, exe) = install(dir.path());
    let out = root.join("exchange.json");
    let output = fablex(&[
        "observations",
        "export",
        root.to_str().unwrap(),
        "--exe",
        exe.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    assert!(!output.status.success());
    assert!(!out.exists());
    assert_private(&output);
}

#[test]
fn rules_that_claim_native_bindings_are_refused() {
    let dir = TempDir::new().unwrap();
    let (root, exe) = install(dir.path());
    let rules = dir.path().join("bad-rules.json");
    fs::write(
        &rules,
        r#"{"bxml":[{"tag":"Action","key":"id","facts":[{"attr":"selector","predicate":"routes_to"}]}]}"#,
    )
    .unwrap();
    let out = dir.path().join("exchange.json");
    let output = fablex(&[
        "observations",
        "export",
        root.to_str().unwrap(),
        "--exe",
        exe.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--rules",
        rules.to_str().unwrap(),
    ]);
    assert!(!output.status.success());
    assert!(!out.exists());
}

#[test]
fn export_refuses_output_the_importer_would_reject_whole() {
    use forzatech_formats::{StrEncoding, StrEntry, StrFormatKind, StrTable};
    let dir = TempDir::new().unwrap();
    let (root, exe) = install(dir.path());
    let table = StrTable {
        dialect: StrFormatKind::FstrUtf8,
        version: 1,
        entries: (0..70_000u64)
            .map(|i| StrEntry {
                key_hash: i,
                key: Some(format!("k{i}")),
                value: "x".into(),
            })
            .collect(),
    };
    fs::write(
        root.join("loc/en/big.str"),
        table.to_bytes(StrEncoding::Utf8).unwrap(),
    )
    .unwrap();
    let out = dir.path().join("exchange.json");
    let output = fablex(&[
        "observations",
        "export",
        root.to_str().unwrap(),
        "--exe",
        exe.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("fact_limit"));
    assert!(!out.exists());
    assert_private(&output);
}
