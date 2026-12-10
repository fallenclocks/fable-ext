//! Comprehensive tests for `<save_slot>.fablex` co-save sidecars, CRC32 vectors,
//! namespace isolation, atomic persistence, and adversarial OOM-safe parser rejection.

use std::fs;
use std::path::{Path, PathBuf};

use fablex_sdk::{
    cosave_path_for_save, crc32_ieee, CoSaveError, CoSaveStore, COSAVE_FORMAT_VERSION,
    COSAVE_MAGIC, MAX_COSAVE_FILE_BYTES,
};
use serde::{Deserialize, Serialize};
use tempfile::TempDir;

#[test]
fn cosave_path_derivation_edge_cases() {
    assert_eq!(
        cosave_path_for_save(Path::new("slot1.sav")),
        PathBuf::from("slot1.fablex")
    );
    assert_eq!(
        cosave_path_for_save(Path::new("/saves/profile1/slot1.sav")),
        PathBuf::from("/saves/profile1/slot1.fablex")
    );
    assert_eq!(
        cosave_path_for_save(Path::new("save.backup.sav")),
        PathBuf::from("save.backup.fablex")
    );
    assert_eq!(
        cosave_path_for_save(Path::new("slot1")),
        PathBuf::from("slot1.fablex")
    );
    assert_eq!(
        cosave_path_for_save(Path::new("slot1.fablex")),
        PathBuf::from("slot1.fablex")
    );
    assert_eq!(
        cosave_path_for_save(Path::new("dir.with.dots/slot1")),
        PathBuf::from("dir.with.dots/slot1.fablex")
    );
    assert_eq!(
        cosave_path_for_save(Path::new(".autosave")),
        PathBuf::from(".autosave.fablex")
    );
}

#[test]
fn crc32_ieee_standard_vectors() {
    assert_eq!(crc32_ieee(b""), 0x0000_0000);
    assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
    assert_eq!(
        crc32_ieee(b"The quick brown fox jumps over the lazy dog"),
        0x414F_A339
    );
}

#[test]
fn deterministic_round_trip_and_atomic_persistence() {
    let mut store_a = CoSaveStore::new();
    store_a
        .scoped_mut("mod_b")
        .expect("mod_b")
        .set("gold", b"500")
        .expect("set");
    store_a
        .scoped_mut("mod_a")
        .expect("mod_a")
        .set("quest_flag", b"true")
        .expect("set");

    // Reverse insertion order must serialize to byte-identical FXCS payload
    let mut store_b = CoSaveStore::new();
    store_b
        .scoped_mut("mod_a")
        .expect("mod_a")
        .set("quest_flag", b"true")
        .expect("set");
    store_b
        .scoped_mut("mod_b")
        .expect("mod_b")
        .set("gold", b"500")
        .expect("set");

    let bytes_a = store_a.to_bytes().expect("to_bytes a");
    let bytes_b = store_b.to_bytes().expect("to_bytes b");
    assert_eq!(bytes_a, bytes_b);
    assert_eq!(&bytes_a[0..4], &COSAVE_MAGIC);

    let decoded = CoSaveStore::from_bytes(&bytes_a).expect("from_bytes");
    assert_eq!(decoded, store_a);

    // Atomic file persistence via save_for_save / load_for_save leaves zero temp files
    let dir = TempDir::new().expect("tempdir");
    let save_path = dir.path().join("hero_slot_01.sav");
    assert!(CoSaveStore::load_or_new_for_save(&save_path)
        .expect("load_or_new")
        .is_empty());

    store_a.save_for_save(&save_path).expect("save_for_save");
    let reloaded = CoSaveStore::load_for_save(&save_path).expect("load_for_save");
    assert_eq!(reloaded, store_a);

    let files: Vec<String> = fs::read_dir(dir.path())
        .expect("read_dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(files, vec!["hero_slot_01.fablex"]);
}

#[test]
fn strict_namespace_isolation_and_json_helpers() {
    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct QuestProgress {
        stage: u32,
        completed: bool,
    }

    let mut store = CoSaveStore::new();
    {
        let mut a = store.scoped_mut("mod_a").expect("mod_a");
        a.set("counter", b"1").expect("set");
        a.set_json(
            "progress",
            &QuestProgress {
                stage: 3,
                completed: false,
            },
        )
        .expect("set_json");
    }
    {
        let mut a_extra = store.scoped_mut("mod_a_extra").expect("mod_a_extra");
        a_extra.set("counter", b"99").expect("set");
    }
    {
        let mut b = store.scoped_mut("mod_b").expect("mod_b");
        b.set("secret", b"hidden").expect("set");
    }

    // Verify prefix-free isolation: mod_a sees ONLY its own keys
    {
        let a_ref = store.scoped("mod_a").expect("scoped mod_a");
        assert_eq!(a_ref.mod_id(), "mod_a");
        assert_eq!(a_ref.keys(), vec!["counter", "progress"]);
        assert_eq!(a_ref.get("counter").expect("get"), Some(&b"1"[..]));
        assert_eq!(a_ref.get("secret").expect("get"), None);
        assert_eq!(
            a_ref
                .get_json::<QuestProgress>("progress")
                .expect("get_json"),
            Some(QuestProgress {
                stage: 3,
                completed: false
            })
        );
    }

    // Slugs attempting cross-mod spoofing or traversal are rejected
    {
        let mut a = store.scoped_mut("mod_a").expect("scoped_mut");
        for bad_slug in [
            "",
            "mod_b:secret",
            "../other",
            "a/b",
            "a\\b",
            ".",
            "..",
            "bad space",
            "bad\0nul",
        ] {
            assert!(
                matches!(a.get(bad_slug), Err(CoSaveError::InvalidSlug { .. })),
                "get should reject slug '{bad_slug}'"
            );
            assert!(
                matches!(a.set(bad_slug, b"x"), Err(CoSaveError::InvalidSlug { .. })),
                "set should reject slug '{bad_slug}'"
            );
            assert!(
                matches!(a.delete(bad_slug), Err(CoSaveError::InvalidSlug { .. })),
                "delete should reject slug '{bad_slug}'"
            );
        }

        // Clearing mod_a leaves mod_a_extra and mod_b completely untouched
        a.clear();
        assert!(a.keys().is_empty());
    }

    assert_eq!(
        store
            .scoped("mod_a_extra")
            .expect("mod_a_extra")
            .get("counter")
            .expect("get"),
        Some(&b"99"[..])
    );
    assert_eq!(
        store
            .scoped("mod_b")
            .expect("mod_b")
            .get("secret")
            .expect("get"),
        Some(&b"hidden"[..])
    );
}

fn build_raw_fxcs(version: u16, flags: u16, entry_count: u32, payload: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(16 + payload.len());
    buf.extend_from_slice(&COSAVE_MAGIC);
    buf.extend_from_slice(&version.to_le_bytes());
    buf.extend_from_slice(&flags.to_le_bytes());
    buf.extend_from_slice(&entry_count.to_le_bytes());
    buf.extend_from_slice(&crc32_ieee(payload).to_le_bytes());
    buf.extend_from_slice(payload);
    buf
}

fn encode_raw_record(key: &[u8], val: &[u8]) -> Vec<u8> {
    let mut rec = Vec::new();
    rec.extend_from_slice(&(key.len() as u32).to_le_bytes());
    rec.extend_from_slice(key);
    rec.extend_from_slice(&(val.len() as u32).to_le_bytes());
    rec.extend_from_slice(val);
    rec
}

#[test]
fn adversarial_and_oom_safe_parser_rejections() {
    // 1. Empty / truncated header
    assert!(matches!(
        CoSaveStore::from_bytes(&[]),
        Err(CoSaveError::Truncated { .. })
    ));
    assert!(matches!(
        CoSaveStore::from_bytes(b"FXCS\x01\x00"),
        Err(CoSaveError::Truncated { .. })
    ));

    // 2. Bad magic
    let mut bad_magic = build_raw_fxcs(COSAVE_FORMAT_VERSION, 0, 0, &[]);
    bad_magic[0..4].copy_from_slice(b"NOPE");
    assert!(matches!(
        CoSaveStore::from_bytes(&bad_magic),
        Err(CoSaveError::InvalidMagic { .. })
    ));

    // 3. Unsupported versions (0 and 2)
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(0, 0, 0, &[])),
        Err(CoSaveError::UnsupportedVersion { version: 0, .. })
    ));
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(2, 0, 0, &[])),
        Err(CoSaveError::UnsupportedVersion { version: 2, .. })
    ));

    // 4. Non-zero flags
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(COSAVE_FORMAT_VERSION, 1, 0, &[])),
        Err(CoSaveError::UnsupportedFlags { flags: 1 })
    ));

    // 5. Single-bit payload flip -> CRC32 mismatch
    let mut store = CoSaveStore::new();
    store
        .scoped_mut("mod_a")
        .expect("mod_a")
        .set("k1", b"payload_value")
        .expect("set");
    let mut valid_bytes = store.to_bytes().expect("to_bytes");
    let last_idx = valid_bytes.len() - 1;
    valid_bytes[last_idx] ^= 0x01;
    assert!(matches!(
        CoSaveStore::from_bytes(&valid_bytes),
        Err(CoSaveError::ChecksumMismatch { .. })
    ));

    // Corrupt file on disk must error in load_or_new (never silently reset!)
    let dir = TempDir::new().expect("tempdir");
    let corrupt_path = dir.path().join("corrupt.fablex");
    fs::write(&corrupt_path, &valid_bytes).expect("write corrupt");
    assert!(matches!(
        CoSaveStore::load_or_new(&corrupt_path),
        Err(CoSaveError::ChecksumMismatch { .. })
    ));

    // 6. Bogus entry_count = u32::MAX with valid CRC -> rejected OOM-safely before allocating
    let oom_entries = build_raw_fxcs(COSAVE_FORMAT_VERSION, 0, u32::MAX, &[]);
    assert!(matches!(
        CoSaveStore::from_bytes(&oom_entries),
        Err(CoSaveError::EntryLimitExceeded { .. })
    ));

    // 7. Declared entry_count within MAX_COSAVE_ENTRIES but exceeding payload bounds
    let underflow_entries = build_raw_fxcs(COSAVE_FORMAT_VERSION, 0, 10, &[]);
    assert!(matches!(
        CoSaveStore::from_bytes(&underflow_entries),
        Err(CoSaveError::Truncated { .. })
    ));

    // 8. Bogus key_len > remaining with valid CRC
    let mut bad_key_len = Vec::new();
    bad_key_len.extend_from_slice(&200u32.to_le_bytes());
    bad_key_len.extend_from_slice(b"mod_a:x12345");
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(COSAVE_FORMAT_VERSION, 0, 1, &bad_key_len)),
        Err(CoSaveError::Truncated { .. })
    ));

    // 9. Bogus val_len > remaining with valid CRC (OOM-safe before Vec allocation!)
    let mut bad_val_len = Vec::new();
    bad_val_len.extend_from_slice(&7u32.to_le_bytes());
    bad_val_len.extend_from_slice(b"mod_a:k");
    bad_val_len.extend_from_slice(&1_000_000u32.to_le_bytes());
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(COSAVE_FORMAT_VERSION, 0, 1, &bad_val_len)),
        Err(CoSaveError::Truncated { .. })
    ));

    // 10. Invalid UTF-8 key
    let bad_utf8_rec = encode_raw_record(&[0xFF, 0xFE, b':', b'a'], b"v");
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(COSAVE_FORMAT_VERSION, 0, 1, &bad_utf8_rec)),
        Err(CoSaveError::InvalidUtf8 { .. })
    ));

    // 11. Unnamespaced key and invalid mod_id in key
    let unnamespaced = encode_raw_record(b"no_colon_key", b"v");
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(COSAVE_FORMAT_VERSION, 0, 1, &unnamespaced)),
        Err(CoSaveError::InvalidNamespacedKey { .. })
    ));
    let bad_mod_key = encode_raw_record(b"_runtime:hack", b"v");
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(COSAVE_FORMAT_VERSION, 0, 1, &bad_mod_key)),
        Err(CoSaveError::InvalidNamespacedKey { .. })
    ));

    // 12. Duplicate keys
    let mut dup_payload = encode_raw_record(b"mod_a:dup", b"1");
    dup_payload.extend_from_slice(&encode_raw_record(b"mod_a:dup", b"2"));
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(COSAVE_FORMAT_VERSION, 0, 2, &dup_payload)),
        Err(CoSaveError::DuplicateKey { .. })
    ));

    // 13. Unsorted keys
    let mut unsorted_payload = encode_raw_record(b"mod_b:a", b"1");
    unsorted_payload.extend_from_slice(&encode_raw_record(b"mod_a:z", b"2"));
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(
            COSAVE_FORMAT_VERSION,
            0,
            2,
            &unsorted_payload
        )),
        Err(CoSaveError::UnsortedKeys { .. })
    ));

    // 14. Trailing garbage byte with valid CRC
    let mut trailing = encode_raw_record(b"mod_a:ok", b"1");
    trailing.push(0x99);
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(COSAVE_FORMAT_VERSION, 0, 1, &trailing)),
        Err(CoSaveError::TrailingBytes { remaining: 1 })
    ));

    // 15. Input exceeding MAX_COSAVE_FILE_BYTES (metadata fast-reject on file too)
    let oversized_path = dir.path().join("too_big.fablex");
    let oversized_file = fs::File::create(&oversized_path).expect("create oversized");
    oversized_file
        .set_len((MAX_COSAVE_FILE_BYTES as u64) + 1)
        .expect("set_len sparse");
    assert!(matches!(
        CoSaveStore::load_from_file(&oversized_path),
        Err(CoSaveError::FileTooLarge { .. })
    ));
}

#[test]
fn atomic_write_rejects_degenerate_paths_without_touching_cwd() {
    let mut store = CoSaveStore::new();
    store
        .scoped_mut("mod_a")
        .expect("mod_a")
        .set("k", b"v")
        .expect("set");

    let cwd = std::env::current_dir().expect("cwd");
    let count_fablex_tmps = || -> usize {
        fs::read_dir(&cwd)
            .expect("read cwd")
            .filter_map(Result::ok)
            .filter(|e| {
                let name = e.file_name();
                let s = name.to_string_lossy();
                s.starts_with(".fablex.") && s.ends_with(".tmp")
            })
            .count()
    };
    let before_tmps = count_fablex_tmps();

    for bad_path in ["", "/", ".", "..", "dir/.."] {
        let err = store
            .save_to_file(Path::new(bad_path))
            .expect_err("degenerate path must fail");
        assert!(
            matches!(
                err,
                CoSaveError::Io { ref source, .. }
                    if source.kind() == std::io::ErrorKind::InvalidInput
            ),
            "expected InvalidInput for save_to_file({bad_path:?}), got {err:?}"
        );
    }

    for bad_save in ["", "/", ".", ".."] {
        let err = store
            .save_for_save(Path::new(bad_save))
            .expect_err("degenerate save path must fail");
        assert!(
            matches!(
                err,
                CoSaveError::Io { ref source, .. }
                    if source.kind() == std::io::ErrorKind::InvalidInput
            ),
            "expected InvalidInput for save_for_save({bad_save:?}), got {err:?}"
        );
    }

    assert_eq!(
        count_fablex_tmps(),
        before_tmps,
        "degenerate paths must never create temp files in CWD"
    );
}
