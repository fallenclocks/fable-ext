//! Comprehensive tests for `<save_slot>.fablex` co-save sidecars, CRC32 vectors,
//! namespace isolation, atomic persistence, and adversarial OOM-safe parser rejection.

use std::fs;
use std::path::{Path, PathBuf};

use fablex_sdk::{
    cosave_path_for_save, crc32_ieee, ActorLimits, CoSaveError, CoSaveStore, SaveSweepPolicy,
    COSAVE_FLAG_HAS_PARKED, COSAVE_FLAG_PENDING, COSAVE_FORMAT_VERSION, COSAVE_FORMAT_VERSION_V1,
    COSAVE_FORMAT_VERSION_V2, COSAVE_HASH_ALG_SHA256, COSAVE_MAGIC, COSAVE_V3_HEADER_LEN,
    MAX_COSAVE_FILE_BYTES,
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
    let mut bad_magic = build_raw_fxcs(COSAVE_FORMAT_VERSION_V1, 0, 0, &[]);
    bad_magic[0..4].copy_from_slice(b"NOPE");
    assert!(matches!(
        CoSaveStore::from_bytes(&bad_magic),
        Err(CoSaveError::InvalidMagic { .. })
    ));

    // 3. Unsupported versions (0 and 4)
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(0, 0, 0, &[])),
        Err(CoSaveError::UnsupportedVersion { version: 0, .. })
    ));
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(4, 0, 0, &[])),
        Err(CoSaveError::UnsupportedVersion { version: 4, .. })
    ));

    // 4. Non-zero flags
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(COSAVE_FORMAT_VERSION_V1, 1, 0, &[])),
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
    let oom_entries = build_raw_fxcs(COSAVE_FORMAT_VERSION_V1, 0, u32::MAX, &[]);
    assert!(matches!(
        CoSaveStore::from_bytes(&oom_entries),
        Err(CoSaveError::EntryLimitExceeded { .. })
    ));

    // 7. Declared entry_count within MAX_COSAVE_ENTRIES but exceeding payload bounds
    let underflow_entries = build_raw_fxcs(COSAVE_FORMAT_VERSION_V1, 0, 10, &[]);
    assert!(matches!(
        CoSaveStore::from_bytes(&underflow_entries),
        Err(CoSaveError::Truncated { .. })
    ));

    // 8. Bogus key_len > remaining with valid CRC
    let mut bad_key_len = Vec::new();
    bad_key_len.extend_from_slice(&200u32.to_le_bytes());
    bad_key_len.extend_from_slice(b"mod_a:x12345");
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(
            COSAVE_FORMAT_VERSION_V1,
            0,
            1,
            &bad_key_len
        )),
        Err(CoSaveError::Truncated { .. })
    ));

    // 9. Bogus val_len > remaining with valid CRC (OOM-safe before Vec allocation!)
    let mut bad_val_len = Vec::new();
    bad_val_len.extend_from_slice(&7u32.to_le_bytes());
    bad_val_len.extend_from_slice(b"mod_a:k");
    bad_val_len.extend_from_slice(&1_000_000u32.to_le_bytes());
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(
            COSAVE_FORMAT_VERSION_V1,
            0,
            1,
            &bad_val_len
        )),
        Err(CoSaveError::Truncated { .. })
    ));

    // 10. Invalid UTF-8 key
    let bad_utf8_rec = encode_raw_record(&[0xFF, 0xFE, b':', b'a'], b"v");
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(
            COSAVE_FORMAT_VERSION_V1,
            0,
            1,
            &bad_utf8_rec
        )),
        Err(CoSaveError::InvalidUtf8 { .. })
    ));

    // 11. Unnamespaced key and invalid mod_id in key
    let unnamespaced = encode_raw_record(b"no_colon_key", b"v");
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(
            COSAVE_FORMAT_VERSION_V1,
            0,
            1,
            &unnamespaced
        )),
        Err(CoSaveError::InvalidNamespacedKey { .. })
    ));
    let bad_mod_key = encode_raw_record(b"_runtime:hack", b"v");
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(
            COSAVE_FORMAT_VERSION_V1,
            0,
            1,
            &bad_mod_key
        )),
        Err(CoSaveError::InvalidNamespacedKey { .. })
    ));

    // 12. Duplicate keys
    let mut dup_payload = encode_raw_record(b"mod_a:dup", b"1");
    dup_payload.extend_from_slice(&encode_raw_record(b"mod_a:dup", b"2"));
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(
            COSAVE_FORMAT_VERSION_V1,
            0,
            2,
            &dup_payload
        )),
        Err(CoSaveError::DuplicateKey { .. })
    ));

    // 13. Unsorted keys
    let mut unsorted_payload = encode_raw_record(b"mod_b:a", b"1");
    unsorted_payload.extend_from_slice(&encode_raw_record(b"mod_a:z", b"2"));
    assert!(matches!(
        CoSaveStore::from_bytes(&build_raw_fxcs(
            COSAVE_FORMAT_VERSION_V1,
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
        CoSaveStore::from_bytes(&build_raw_fxcs(COSAVE_FORMAT_VERSION_V1, 0, 1, &trailing)),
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

fn installed(ids: &[&str]) -> std::collections::BTreeSet<String> {
    ids.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn version_1_files_load_save_as_version_2_and_reload_identically() {
    let rec = encode_raw_record(b"mod_a:gold", b"42");
    let v1 = build_raw_fxcs(COSAVE_FORMAT_VERSION_V1, 0, 1, &rec);
    let store = CoSaveStore::from_bytes(&v1).expect("v1 loads");
    assert_eq!(
        store.scoped("mod_a").unwrap().get("gold").unwrap(),
        Some(&b"42"[..])
    );
    assert_eq!(store.actor_entry_count(), 0);
    let v2 = store.to_bytes().unwrap();
    assert_eq!(u16::from_le_bytes([v2[4], v2[5]]), COSAVE_FORMAT_VERSION);
    let again = CoSaveStore::from_bytes(&v2).unwrap();
    assert_eq!(again, store);
    assert_eq!(again.to_bytes().unwrap(), v2);
}

#[test]
fn actor_data_is_scoped_byte_deterministic_and_round_trips() {
    let fill = |order: &[(u64, &str, &str)]| {
        let mut s = CoSaveStore::new();
        for (actor, m, slug) in order {
            s.scoped_mut(m)
                .unwrap()
                .actor(*actor)
                .unwrap()
                .set(slug, format!("{actor}{m}{slug}"))
                .unwrap();
        }
        s.scoped_mut("mod_a").unwrap().set("global", b"g").unwrap();
        s
    };
    let entries = [
        (7u64, "mod_a", "body"),
        (7, "mod_b", "body"),
        (3, "mod_a", "shape"),
        ((1 << 63) | 5, "mod_a", "body"),
    ];
    let mut reversed = entries;
    reversed.reverse();
    let a = fill(&entries);
    let b = fill(&reversed);
    assert_eq!(a.to_bytes().unwrap(), b.to_bytes().unwrap());

    let loaded = CoSaveStore::from_bytes(&a.to_bytes().unwrap()).unwrap();
    assert_eq!(loaded, a);
    let view = loaded.scoped("mod_a").unwrap();
    assert_eq!(view.actor_ids(), vec![3, 7, (1 << 63) | 5]);
    assert_eq!(
        view.actor(7).unwrap().get("body").unwrap(),
        Some(&b"7mod_abody"[..])
    );
    assert_eq!(view.actor(7).unwrap().keys(), vec!["body"]);
    // mod_b cannot see mod_a's data for the same actor and vice versa.
    assert_eq!(
        loaded
            .scoped("mod_b")
            .unwrap()
            .actor(3)
            .unwrap()
            .get("shape")
            .unwrap(),
        None
    );
    assert!(matches!(view.actor(0), Err(CoSaveError::InvalidActor)));

    let mut m = loaded.clone();
    let mut scoped = m.scoped_mut("mod_a").unwrap();
    let mut actor = scoped.actor(7).unwrap();
    assert!(actor.delete("body").unwrap());
    assert!(!actor.delete("body").unwrap());
    assert_eq!(scoped.actor(3).unwrap().clear(), 1);
    assert_eq!(scoped.actor_ids(), vec![(1 << 63) | 5]);
}

#[test]
fn sweep_drops_only_actors_known_to_be_gone() {
    let mut s = CoSaveStore::new();
    for actor in [1u64, 2, 3] {
        s.scoped_mut("mod_a")
            .unwrap()
            .actor(actor)
            .unwrap()
            .set("k", b"v")
            .unwrap();
    }
    // Enumeration unavailable: nothing is ever deleted.
    let r = s.prepare_for_save(&installed(&["mod_a"]), None, 20);
    assert_eq!(r.dropped_actor_entries, 0);
    assert_eq!(s.actor_entry_count(), 3);
    // Positive knowledge: actor 2 is gone.
    let live = [1u64, 3].into_iter().collect();
    let r = s.prepare_for_save(&installed(&["mod_a"]), Some(&live), 20);
    assert_eq!((r.dropped_actor_entries, r.dropped_actors), (1, 1));
    assert_eq!(s.scoped("mod_a").unwrap().actor_ids(), vec![1, 3]);
    assert_eq!(s.save_counter(), 2);
}

#[test]
fn orphaned_mods_are_kept_for_the_window_then_dropped_and_restore_if_reinstalled() {
    let mut s = CoSaveStore::new();
    s.scoped_mut("gone_mod").unwrap().set("g", b"1").unwrap();
    s.scoped_mut("gone_mod")
        .unwrap()
        .actor(9)
        .unwrap()
        .set("k", b"v")
        .unwrap();
    s.scoped_mut("kept_mod").unwrap().set("g", b"1").unwrap();
    let both = installed(&["gone_mod", "kept_mod"]);
    let only_kept = installed(&["kept_mod"]);
    s.prepare_for_save(&both, None, 3);

    // Missing for 3 saves: still kept, and survives a round trip through the file.
    for left in [3u64, 2, 1] {
        let r = s.prepare_for_save(&only_kept, None, 3);
        assert_eq!(r.kept_orphan_mods.get("gone_mod"), Some(&left));
        s = CoSaveStore::from_bytes(&s.to_bytes().unwrap()).unwrap();
    }
    // Reinstalled inside the window: everything is back, and the window resets.
    s.prepare_for_save(&both, None, 3);
    assert_eq!(
        s.scoped("gone_mod").unwrap().get("g").unwrap(),
        Some(&b"1"[..])
    );
    for _ in 0..3 {
        s.prepare_for_save(&only_kept, None, 3);
    }
    let r = s.prepare_for_save(&only_kept, None, 3);
    assert_eq!(r.dropped_orphan_mods.get("gone_mod"), Some(&2));
    assert!(s.mods_with_data().iter().all(|m| m == "kept_mod"));
}

#[test]
fn actor_limits_are_enforced() {
    let mut s = CoSaveStore::new();
    s.set_actor_limits(ActorLimits {
        bytes_per_actor: 16,
        bytes_per_mod: 24,
    });
    let mut m = s.scoped_mut("mod_a").unwrap();
    m.actor(1).unwrap().set("a", vec![0u8; 10]).unwrap();
    assert!(matches!(
        m.actor(1).unwrap().set("b", vec![0u8; 10]),
        Err(CoSaveError::ActorQuotaExceeded {
            scope: "per actor",
            ..
        })
    ));
    // Overwriting counts the new size, not old + new.
    m.actor(1).unwrap().set("a", vec![0u8; 12]).unwrap();
    m.actor(2).unwrap().set("a", vec![0u8; 10]).unwrap();
    assert!(matches!(
        m.actor(3).unwrap().set("a", vec![0u8; 10]),
        Err(CoSaveError::ActorQuotaExceeded {
            scope: "per mod",
            ..
        })
    ));
    assert_eq!(s.mod_actor_bytes("mod_a"), 13 + 11);
}

fn rehash_v3(buf: &mut [u8]) {
    let header_len = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]) as usize;
    let body_crc = crc32_ieee(&buf[header_len..]);
    buf[152..156].copy_from_slice(&body_crc.to_le_bytes());
    let header_crc = crc32_ieee(&buf[0..156]);
    buf[156..160].copy_from_slice(&header_crc.to_le_bytes());
}

#[test]
fn corrupt_version_3_sections_are_rejected() {
    let mut s = CoSaveStore::new();
    s.scoped_mut("mod_a")
        .unwrap()
        .actor(5)
        .unwrap()
        .set("k", b"v")
        .unwrap();
    let good = s.to_bytes().unwrap();
    // Truncate the payload and fix both CRCs so only the structure is wrong.
    let mut cut = good[..good.len() - 4].to_vec();
    rehash_v3(&mut cut);
    assert!(matches!(
        CoSaveStore::from_bytes(&cut),
        Err(CoSaveError::Truncated { .. })
    ));
    // Actor ID 0 is refused.
    let mut zero = good.clone();
    let pos = COSAVE_V3_HEADER_LEN + 4; // v3 header + actor count (0 global entries)
    zero[pos..pos + 8].copy_from_slice(&0u64.to_le_bytes());
    rehash_v3(&mut zero);
    assert!(matches!(
        CoSaveStore::from_bytes(&zero),
        Err(CoSaveError::InvalidActor)
    ));
}

#[test]
fn v3_header_and_body_corruption_are_told_apart() {
    let mut s = CoSaveStore::new();
    s.set_lineage(0x0123_4567_89AB_CDEF_FEDC_BA98_7654_3210);
    s.set_checkpoint(12);
    s.set_written_unix_ms(1_735_000_000_000);
    s.set_save_hash(Some([0xAA; 32]));
    s.set_replaces(Some([0xBB; 32]));
    s.set_game_build([0xCC; 32]);
    s.scoped_mut("mod_a").unwrap().set("k", b"payload").unwrap();

    let good = s.to_bytes().unwrap();
    assert_eq!(
        u16::from_le_bytes([good[4], good[5]]),
        COSAVE_FORMAT_VERSION
    );
    assert_eq!(
        u32::from_le_bytes([good[8], good[9], good[10], good[11]]) as usize,
        COSAVE_V3_HEADER_LEN
    );

    // Flip a bit in the header (checkpoint field): distinct HeaderChecksumMismatch.
    let mut bad_header = good.clone();
    bad_header[32] ^= 0x01;
    assert!(matches!(
        CoSaveStore::from_bytes(&bad_header),
        Err(CoSaveError::HeaderChecksumMismatch { .. })
    ));
    assert!(matches!(
        CoSaveStore::read_header_from_bytes(&bad_header),
        Err(CoSaveError::HeaderChecksumMismatch { .. })
    ));

    // Flip a bit in the body: header CRC still passes, body CRC fails with ChecksumMismatch.
    let mut bad_body = good.clone();
    let last = bad_body.len() - 1;
    bad_body[last] ^= 0x01;
    assert!(CoSaveStore::read_header_from_bytes(&bad_body).is_ok());
    assert!(matches!(
        CoSaveStore::from_bytes(&bad_body),
        Err(CoSaveError::ChecksumMismatch { .. })
    ));
}

#[test]
fn v3_header_only_reader_forward_compat_and_ledger_fields() {
    let mut s = CoSaveStore::new();
    let lineage = s.ensure_lineage();
    assert_ne!(lineage, 0);
    assert_eq!(s.ensure_lineage(), lineage);
    s.set_checkpoint(7);
    s.set_written_unix_ms(1_700_000_001_234);
    s.set_save_hash(Some([0x11; 32]));
    s.set_replaces(Some([0x22; 32]));
    s.set_game_build([0x33; 32]);
    s.scoped_mut("mod_a").unwrap().set("gold", b"99").unwrap();
    s.set_mod_schema_version("mod_a", 3).unwrap();
    s.set_mod_parked("mod_b", true).unwrap();
    s.set_mod_schema_version("mod_b", 2).unwrap();

    let dir = TempDir::new().unwrap();
    let path = dir.path().join("slot.fablex");
    s.save_to_file(&path).unwrap();

    let hdr = CoSaveStore::read_header_from_file(&path).unwrap();
    assert_eq!(hdr.version, 3);
    assert_eq!(hdr.header_len as usize, COSAVE_V3_HEADER_LEN);
    assert_eq!(hdr.flags, COSAVE_FLAG_HAS_PARKED);
    assert!(!hdr.is_pending());
    assert!(hdr.has_parked());
    assert_eq!(hdr.lineage, lineage);
    assert_eq!(hdr.checkpoint, 7);
    assert_eq!(hdr.written_unix_ms, 1_700_000_001_234);
    assert_eq!(hdr.hash_alg, COSAVE_HASH_ALG_SHA256);
    assert_eq!(hdr.save_hash, Some([0x11; 32]));
    assert_eq!(hdr.replaces, Some([0x22; 32]));
    assert_eq!(hdr.game_build, [0x33; 32]);

    let loaded = CoSaveStore::load_from_file(&path).unwrap();
    assert_eq!(loaded, s);
    assert_eq!(loaded.mod_schema_version("mod_a"), Some(3));
    assert!(!loaded.is_mod_parked("mod_a"));
    assert_eq!(loaded.mod_schema_version("mod_b"), Some(2));
    assert!(loaded.is_mod_parked("mod_b"));

    // Pending flag clears save_hash on write and read.
    let mut pending = s.clone();
    pending.set_pending(true);
    let pending_bytes = pending.to_bytes().unwrap();
    let pending_hdr = CoSaveStore::read_header_from_bytes(&pending_bytes).unwrap();
    assert!(pending_hdr.is_pending());
    assert_eq!(pending_hdr.flags & COSAVE_FLAG_PENDING, COSAVE_FLAG_PENDING);
    assert_eq!(pending_hdr.save_hash, None);
    let pending_back = CoSaveStore::from_bytes(&pending_bytes).unwrap();
    assert!(pending_back.is_pending());
    assert_eq!(pending_back.save_hash(), None);

    // Forward-compatible larger header (header_len = 192 with 32 trailing extension bytes).
    let raw = s.to_bytes().unwrap();
    let mut extended = Vec::with_capacity(raw.len() + 32);
    extended.extend_from_slice(&raw[..COSAVE_V3_HEADER_LEN]);
    extended.extend_from_slice(&[0x5Au8; 32]);
    extended.extend_from_slice(&raw[COSAVE_V3_HEADER_LEN..]);
    extended[8..12].copy_from_slice(&(192u32).to_le_bytes());
    rehash_v3(&mut extended);
    let ext_loaded = CoSaveStore::from_bytes(&extended).unwrap();
    assert_eq!(ext_loaded, s);
}

#[test]
fn version_2_files_load_and_upgrade_to_version_3() {
    // Hand-build a canonical FXCS v2 container (16-byte header + global + actor + ledger + issued).
    let mut payload = encode_raw_record(b"mod_a:gold", b"77");
    // 1 actor entry: (actor=42, mod_id="mod_a", slug="hp", val="100")
    payload.extend_from_slice(&1u32.to_le_bytes());
    payload.extend_from_slice(&42u64.to_le_bytes());
    payload.push(5u8);
    payload.extend_from_slice(b"mod_a");
    payload.push(2u8);
    payload.extend_from_slice(b"hp");
    payload.extend_from_slice(&3u32.to_le_bytes());
    payload.extend_from_slice(b"100");
    // Mod ledger: save_counter=5, 1 entry ("mod_a", last_seen=5)
    payload.extend_from_slice(&5u64.to_le_bytes());
    payload.extend_from_slice(&1u32.to_le_bytes());
    payload.push(5u8);
    payload.extend_from_slice(b"mod_a");
    payload.extend_from_slice(&5u64.to_le_bytes());
    // Issued IDs: next_issued_id=2, 1 entry ("seed", 1<<63 | 1)
    payload.extend_from_slice(&2u64.to_le_bytes());
    payload.extend_from_slice(&1u32.to_le_bytes());
    payload.extend_from_slice(&4u16.to_le_bytes());
    payload.extend_from_slice(b"seed");
    payload.extend_from_slice(&((1u64 << 63) | 1).to_le_bytes());

    let v2_bytes = build_raw_fxcs(COSAVE_FORMAT_VERSION_V2, 0, 1, &payload);
    let hdr = CoSaveStore::read_header_from_bytes(&v2_bytes).unwrap();
    assert_eq!(hdr.version, COSAVE_FORMAT_VERSION_V2);
    assert_eq!(hdr.header_len, 16);

    let loaded = CoSaveStore::from_bytes(&v2_bytes).expect("v2 must load");
    assert_eq!(
        loaded.scoped("mod_a").unwrap().get("gold").unwrap(),
        Some(&b"77"[..])
    );
    assert_eq!(
        loaded
            .scoped("mod_a")
            .unwrap()
            .actor(42)
            .unwrap()
            .get("hp")
            .unwrap(),
        Some(&b"100"[..])
    );
    assert_eq!(loaded.save_counter(), 5);
    assert_eq!(loaded.checkpoint(), 5);
    assert_eq!(loaded.mod_schema_version("mod_a"), Some(1));
    assert!(!loaded.is_mod_parked("mod_a"));

    // Saving upgrades to version 3 and round-trips identically.
    let v3_bytes = loaded.to_bytes().unwrap();
    assert_eq!(u16::from_le_bytes([v3_bytes[4], v3_bytes[5]]), 3);
    let reloaded = CoSaveStore::from_bytes(&v3_bytes).unwrap();
    assert_eq!(reloaded, loaded);
}

#[test]
fn issued_actor_ids_are_stable_and_marked() {
    let mut s = CoSaveStore::new();
    let a = s.issue_actor_id(b"spawn:bandit:1").unwrap();
    let b = s.issue_actor_id(b"spawn:bandit:2").unwrap();
    assert_ne!(a, b);
    assert_eq!(a >> 63, 1);
    assert_eq!(s.issue_actor_id(b"spawn:bandit:1"), Some(a));
    assert_eq!(s.issue_actor_id(b""), None);
    let back = CoSaveStore::from_bytes(&s.to_bytes().unwrap()).unwrap();
    let mut back = back;
    assert_eq!(back.issue_actor_id(b"spawn:bandit:2"), Some(b));
}

#[test]
fn content_id_rows_round_trip_and_replace() {
    use std::collections::BTreeMap;
    let mut store = fablex_sdk::CoSaveStore::new();
    store.set_character_seed(7);
    let rows = BTreeMap::from([("a:x".to_owned(), 0xF300_0001_u32), ("b:y".to_owned(), 5)]);
    store.set_content_ids(&rows);
    let back = fablex_sdk::CoSaveStore::from_bytes(&store.to_bytes().unwrap()).unwrap();
    assert_eq!(back.content_ids(), rows);
    let mut back = back;
    back.set_content_ids(&BTreeMap::from([("c:z".to_owned(), 9)]));
    assert_eq!(back.content_ids().keys().collect::<Vec<_>>(), ["c:z"]);
    // The character seed shares the table and is untouched.
    assert_eq!(back.character_seed(), 7);
}

#[test]
fn parked_mod_survives_50_saves_and_restores_on_reinstall() {
    let mut store = CoSaveStore::new();
    store
        .scoped_mut("traveler")
        .unwrap()
        .set("journal", b"chapter-4")
        .unwrap();
    store
        .scoped_mut("traveler")
        .unwrap()
        .actor(11)
        .unwrap()
        .set("bond", b"ally")
        .unwrap();
    store.scoped_mut("stay").unwrap().set("k", b"v").unwrap();

    let both = installed(&["traveler", "stay"]);
    let only_stay = installed(&["stay"]);
    let policy = SaveSweepPolicy::default(); // orphan_keep_saves: None, parked_bytes_max: 16 MiB

    store.prepare_for_save_with_policy(&both, None, policy);
    assert!(!store.has_parked_data());

    // Remove `traveler` for 50 consecutive saves, round-tripping through v3 bytes every 10 saves.
    for save_idx in 0..50 {
        let rep = store.prepare_for_save_with_policy(&only_stay, None, policy);
        assert!(rep.dropped_orphan_mods.is_empty());
        assert!(rep.evicted_parked_mods.is_empty());
        assert!(rep.parked_mods.contains("traveler"));
        assert!(store.is_mod_parked("traveler"));
        assert!(store.has_parked_data());
        if save_idx % 10 == 0 {
            let bytes = store.to_bytes().unwrap();
            let hdr = CoSaveStore::read_header_from_bytes(&bytes).unwrap();
            assert!(hdr.has_parked());
            store = CoSaveStore::from_bytes(&bytes).unwrap();
        }
    }

    // Reinstall `traveler`: its global and per-actor data are completely intact and unparked.
    let rep = store.prepare_for_save_with_policy(&both, None, policy);
    assert!(!rep.parked_mods.contains("traveler"));
    assert!(!store.is_mod_parked("traveler"));
    assert!(!store.has_parked_data());
    assert_eq!(
        store.scoped("traveler").unwrap().get("journal").unwrap(),
        Some(&b"chapter-4"[..])
    );
    assert_eq!(
        store
            .scoped("traveler")
            .unwrap()
            .actor(11)
            .unwrap()
            .get("bond")
            .unwrap(),
        Some(&b"ally"[..])
    );
}

#[test]
fn protected_actor_and_schema_only_rows_survive_until_reactivation() {
    let mut store = CoSaveStore::new();
    for owner in ["active", "absent", "protected"] {
        store
            .scoped_mut(owner)
            .unwrap()
            .actor(7)
            .unwrap()
            .set("state", b"saved")
            .unwrap();
    }
    store
        .scoped_mut("absent")
        .unwrap()
        .set("key", b"value")
        .unwrap();
    let protected = installed(&["protected", "empty"]);
    for owner in &protected {
        store.set_mod_schema_version(owner, 3).unwrap();
    }
    let all = installed(&["active", "absent", "protected", "empty"]);
    store.prepare_for_save_with_policy(&all, None, SaveSweepPolicy::default());
    let policy = SaveSweepPolicy {
        orphan_keep_saves: Some(0),
        parked_bytes_max: 1,
    };
    for pass in 0..2 {
        let report = store.prepare_for_save_with_protected_mods(
            &installed(&["active"]),
            &protected,
            Some(&Default::default()),
            policy,
        );
        if pass == 0 {
            assert_eq!(report.dropped_actor_entries, 2);
            assert_eq!(report.dropped_orphan_mods.get("absent"), Some(&1));
        }
        assert_eq!(report.parked_mods, protected);
        assert!(report.evicted_parked_mods.is_empty());
        store = CoSaveStore::from_bytes(&store.to_bytes().unwrap()).unwrap();
        for owner in &protected {
            assert!(store.is_mod_parked(owner));
            assert_eq!(store.mod_schema_version(owner), Some(3));
            assert_eq!(store.mod_ledger()[owner].last_seen, 1);
        }
        assert_eq!(store.mods_with_data(), installed(&["protected"]));
    }
    store.prepare_for_save_with_policy(&all, None, policy);
    assert!(!store.has_parked_data());
    assert_eq!(store.mod_schema_version("empty"), Some(3));
    assert_eq!(
        store
            .scoped("protected")
            .unwrap()
            .actor(7)
            .unwrap()
            .get("state")
            .unwrap(),
        Some(&b"saved"[..])
    );
}

#[test]
fn protected_mods_do_not_consume_the_absent_mod_budget() {
    let mut store = CoSaveStore::new();
    store
        .scoped_mut("absent")
        .unwrap()
        .set("key", b"v")
        .unwrap();
    store
        .scoped_mut("protected")
        .unwrap()
        .set("key", b"larger value")
        .unwrap();
    let mut policy = SaveSweepPolicy {
        orphan_keep_saves: None,
        parked_bytes_max: store.mod_total_bytes("absent"),
    };
    let protected = installed(&["protected"]);
    let report = store.prepare_for_save_with_protected_mods(&protected, &protected, None, policy);
    assert_eq!(report.parked_mods, installed(&["absent", "protected"]));
    assert!(report.evicted_parked_mods.is_empty());
    policy.parked_bytes_max = 1;
    let report =
        store.prepare_for_save_with_protected_mods(&installed(&[]), &protected, None, policy);
    assert!(report.evicted_parked_mods.contains_key("absent"));
    assert_eq!(report.parked_mods, protected);
    assert_eq!(
        store.scoped("protected").unwrap().get("key").unwrap(),
        Some(&b"larger value"[..])
    );
}

#[test]
fn parked_bytes_max_evicts_least_recently_seen_mod_first() {
    let mut store = CoSaveStore::new();
    for m in ["mod_old", "mod_mid", "mod_new", "stay"] {
        store
            .scoped_mut(m)
            .unwrap()
            .set("blob", vec![b'x'; 40])
            .unwrap();
    }
    let policy_big = SaveSweepPolicy {
        parked_bytes_max: 1024,
        orphan_keep_saves: None,
    };
    // Save 1: all 4 installed (last_seen = 1)
    store.prepare_for_save_with_policy(
        &installed(&["mod_old", "mod_mid", "mod_new", "stay"]),
        None,
        policy_big,
    );
    // Save 2: mod_old removed (last_seen stays 1)
    store.prepare_for_save_with_policy(
        &installed(&["mod_mid", "mod_new", "stay"]),
        None,
        policy_big,
    );
    // Save 3: mod_mid removed (last_seen = 2)
    store.prepare_for_save_with_policy(&installed(&["mod_new", "stay"]), None, policy_big);
    // Save 4: mod_new removed (last_seen = 3), now tighten cap so only 2 parked mods fit (~110 B)
    let mod_size = store.mod_total_bytes("mod_new");
    let tight = SaveSweepPolicy {
        parked_bytes_max: mod_size * 2,
        orphan_keep_saves: None,
    };
    let rep = store.prepare_for_save_with_policy(&installed(&["stay"]), None, tight);
    assert_eq!(
        rep.evicted_parked_mods.keys().collect::<Vec<_>>(),
        vec!["mod_old"],
        "oldest unseen parked mod must be evicted first"
    );
    assert_eq!(rep.evicted_parked_mods["mod_old"].entries, 1);
    assert_eq!(store.scoped("mod_old").unwrap().get("blob").unwrap(), None);
    assert!(store
        .scoped("mod_mid")
        .unwrap()
        .get("blob")
        .unwrap()
        .is_some());
    assert!(store
        .scoped("mod_new")
        .unwrap()
        .get("blob")
        .unwrap()
        .is_some());
}

#[test]
fn explicit_orphan_keep_saves_5_restores_age_based_eviction() {
    let mut store = CoSaveStore::new();
    store.scoped_mut("gone").unwrap().set("k", b"1").unwrap();
    store.scoped_mut("stay").unwrap().set("k", b"1").unwrap();
    let policy = SaveSweepPolicy {
        parked_bytes_max: 16 * 1024 * 1024,
        orphan_keep_saves: Some(5),
    };
    store.prepare_for_save_with_policy(&installed(&["gone", "stay"]), None, policy);
    for _ in 0..5 {
        let rep = store.prepare_for_save_with_policy(&installed(&["stay"]), None, policy);
        assert!(rep.dropped_orphan_mods.is_empty());
    }
    let rep = store.prepare_for_save_with_policy(&installed(&["stay"]), None, policy);
    assert_eq!(rep.dropped_orphan_mods.get("gone"), Some(&1));
    assert_eq!(store.scoped("gone").unwrap().get("k").unwrap(), None);
}

#[test]
fn bounded_change_journal_round_trips_and_counts_overflow() {
    use fablex_sdk::{CoSaveJournalOp, COSAVE_FLAG_HAS_JOURNAL, MAX_COSAVE_JOURNAL_ENTRIES};

    let mut store = CoSaveStore::new();
    store.set_journal_enabled(true);
    store.set_current_frame(42);
    store
        .scoped_mut("mod_a")
        .unwrap()
        .set("gold", b"100")
        .unwrap();
    store
        .scoped_mut("mod_a")
        .unwrap()
        .actor(7)
        .unwrap()
        .set("mood", b"happy")
        .unwrap();
    store.set_current_frame(43);
    store.scoped_mut("mod_a").unwrap().delete("gold").unwrap();

    assert_eq!(store.journal().len(), 3);
    assert_eq!(store.journal_overflow(), 0);
    assert_eq!(store.journal()[0].op, CoSaveJournalOp::Set);
    assert_eq!(store.journal()[0].key, "gold");
    assert_eq!(store.journal()[0].size, 3);
    assert_eq!(store.journal()[0].frame, 42);
    assert_eq!(store.journal()[1].op, CoSaveJournalOp::ActorSet);
    assert_eq!(store.journal()[1].key, "actor:7/mood");
    assert_eq!(store.journal()[2].op, CoSaveJournalOp::Delete);
    assert_eq!(store.journal()[2].frame, 43);

    let bytes = store.to_bytes().unwrap();
    let hdr = CoSaveStore::read_header_from_bytes(&bytes).unwrap();
    assert!(hdr.has_journal());
    assert_ne!(hdr.flags & COSAVE_FLAG_HAS_JOURNAL, 0);
    let loaded = CoSaveStore::from_bytes(&bytes).unwrap();
    assert_eq!(loaded.journal(), store.journal());
    assert_eq!(loaded.journal_overflow(), 0);

    // Exceed capacity by 10 entries -> bounded at MAX_COSAVE_JOURNAL_ENTRIES, overflow = 10.
    let mut big = CoSaveStore::new();
    big.set_journal_enabled(true);
    for i in 0..(MAX_COSAVE_JOURNAL_ENTRIES + 10) {
        big.set_current_frame(i as u64);
        big.scoped_mut("mod_b")
            .unwrap()
            .set("counter", format!("{i}").as_bytes())
            .unwrap();
    }
    assert_eq!(big.journal().len(), MAX_COSAVE_JOURNAL_ENTRIES);
    assert_eq!(big.journal_overflow(), 10);
    assert_eq!(big.journal()[0].frame, 10);
    assert_eq!(
        big.journal().last().unwrap().frame,
        (MAX_COSAVE_JOURNAL_ENTRIES + 9) as u64
    );

    let big_bytes = big.to_bytes().unwrap();
    let big_loaded = CoSaveStore::from_bytes(&big_bytes).unwrap();
    assert_eq!(big_loaded.journal().len(), MAX_COSAVE_JOURNAL_ENTRIES);
    assert_eq!(big_loaded.journal_overflow(), 10);
    assert_eq!(big_loaded.journal(), big.journal());
}

#[test]
fn combined_budget_charges_replacements_and_rejects_atomically() {
    let mut store = CoSaveStore::new();
    assert_eq!(store.mod_total_limit(), MAX_COSAVE_FILE_BYTES);
    store.set_mod_total_limit(16);
    store.set_journal_enabled(true);
    store.set_mod_schema_version("mod_a", 3).unwrap();
    {
        let mut a = store.scoped_mut("mod_a").unwrap();
        a.set("x", b"abc").unwrap(); // mod_a:x + 3 = 10
        a.actor(1).unwrap().set("y", b"12345").unwrap(); // 6
        a.set("x", b"def").unwrap();
    }
    assert_eq!(store.mod_total_bytes("mod_a"), 16);
    let before = store.clone();
    for err in [
        store
            .scoped_mut("mod_a")
            .unwrap()
            .set("x", b"abcd")
            .unwrap_err(),
        store
            .scoped_mut("mod_a")
            .unwrap()
            .actor(1)
            .unwrap()
            .set("y", b"123456")
            .unwrap_err(),
        store
            .scoped_mut("mod_a")
            .unwrap()
            .actor(2)
            .unwrap()
            .set("z", Vec::new())
            .unwrap_err(),
    ] {
        assert!(matches!(
            err,
            CoSaveError::ModQuotaExceeded {
                actual: 17,
                max: 16,
                ..
            }
        ));
        assert!(err.to_string().contains("mod_total_limit_mib"));
    }
    assert_eq!(store, before);
    store
        .scoped_mut("mod_b")
        .unwrap()
        .set("x", b"123456789")
        .unwrap();
    let mut a = store.scoped_mut("mod_a").unwrap();
    assert!(a.actor(1).unwrap().delete("y").unwrap());
    a.set("x", b"123456789").unwrap();
    assert!(a.delete("x").unwrap());
    assert_eq!(store.mod_total_bytes("mod_b"), 16);
    assert_eq!(store.mods_with_data(), ["mod_b".to_owned()].into());
}

#[test]
fn combined_budget_loaded_parked_data_can_shrink_without_eviction() {
    let mut store = CoSaveStore::new();
    let mut a = store.scoped_mut("mod_a").unwrap();
    a.set("x", b"12345").unwrap();
    a.actor(1).unwrap().set("mood", b"calm").unwrap();
    store.set_mod_parked("mod_a", true).unwrap();
    let bytes = store.to_bytes().unwrap();
    let mut loaded = CoSaveStore::from_bytes(&bytes).unwrap();
    loaded.set_mod_total_limit(8);
    assert_eq!(loaded.to_bytes().unwrap(), bytes);
    assert!(loaded.is_mod_parked("mod_a"));
    assert_eq!(loaded.mod_total_bytes("mod_a"), 20);
    let mut a = loaded.scoped_mut("mod_a").unwrap();
    a.set("x", b"1234").unwrap();
    a.actor(1).unwrap().set("mood", b"ok").unwrap();
    assert!(matches!(
        a.set("x", b"12345"),
        Err(CoSaveError::ModQuotaExceeded { .. })
    ));
    assert!(a.delete("x").unwrap());
    a.actor(2).unwrap().set("y", b"1").unwrap();
    assert_eq!(loaded.mod_total_bytes("mod_a"), 8);
    let reloaded = CoSaveStore::from_bytes(&loaded.to_bytes().unwrap()).unwrap();
    assert_eq!(reloaded.mod_total_bytes("mod_a"), 8);
    assert_eq!(reloaded.mod_total_limit(), MAX_COSAVE_FILE_BYTES);
}

#[test]
fn combined_budget_tracks_clear_sweep_and_mod_removal() {
    let mut store = CoSaveStore::new();
    let mut a = store.scoped_mut("mod_a").unwrap();
    a.set("x", b"abc").unwrap();
    for id in 1..=3 {
        a.actor(id).unwrap().set("mood", b"calm").unwrap();
    }
    a.clear();
    assert_eq!(a.actor(1).unwrap().clear(), 1);
    assert_eq!(store.mod_total_bytes("mod_a"), 16);
    store.prepare_for_save(&["mod_a".to_owned()].into(), Some(&[3].into()), 1);
    assert_eq!(store.mod_total_bytes("mod_a"), 8);
    assert_eq!(store.drop_mod_data("mod_a"), 1);
    assert!(store.mods_with_data().is_empty());
}

#[test]
fn incremental_usage_matches_full_scan_after_mixed_transitions() {
    const MODS: [&str; 3] = ["mod_a", "mod_b", "mod_c"];
    const LIMIT: usize = 16;

    fn check(store: &CoSaveStore) {
        let mut owners = std::collections::BTreeSet::new();
        for id in MODS {
            let global: usize = store
                .entries()
                .iter()
                .filter(|(key, _)| key.split_once(':').unwrap().0 == id)
                .map(|(key, value)| key.len() + value.len())
                .sum();
            let actors: usize = store
                .actor_entries()
                .iter()
                .filter(|((_, owner, _), _)| owner == id)
                .map(|((_, _, slug), value)| slug.len() + value.len())
                .sum();
            assert_eq!(store.mod_global_bytes(id), global, "{id}");
            assert_eq!(store.mod_actor_bytes(id), actors, "{id}");
            assert_eq!(store.mod_total_bytes(id), global + actors, "{id}");
            if global + actors > 0 {
                owners.insert(id.to_owned());
            }
        }
        assert_eq!(store.mods_with_data(), owners);
    }

    let mut store = CoSaveStore::new();
    store.set_mod_total_limit(LIMIT);
    store.set_journal_enabled(true);
    let mut order = MODS;
    for _ in 0..MODS.len() {
        let [active, protected, absent] = order;
        for id in order {
            store.scoped_mut(id).unwrap().set("x", b"abc").unwrap();
            check(&store);
            let mut scope = store.scoped_mut(id).unwrap();
            scope.actor(1).unwrap().set("y", b"12345").unwrap();
            check(&store);

            // Global and actor records now jointly fill the 16-byte budget.
            let before = store.clone();
            let err = store.scoped_mut(id).unwrap().set("x", b"abcd");
            assert!(matches!(err, Err(CoSaveError::ModQuotaExceeded { .. })));
            assert_eq!(store, before);
            check(&store);
            let mut scope = store.scoped_mut(id).unwrap();
            let err = scope.actor(1).unwrap().set("y", b"123456");
            assert!(matches!(err, Err(CoSaveError::ModQuotaExceeded { .. })));
            assert_eq!(store, before);
            check(&store);
        }

        assert!(store.scoped_mut(active).unwrap().delete("x").unwrap());
        check(&store);
        let mut scope = store.scoped_mut(active).unwrap();
        scope.actor(2).unwrap().set("z", b"ok").unwrap();
        check(&store);
        let mut scope = store.scoped_mut(active).unwrap();
        assert_eq!(scope.actor(2).unwrap().clear(), 1);
        check(&store);
        let mut scope = store.scoped_mut(absent).unwrap();
        assert!(scope.actor(1).unwrap().delete("y").unwrap());
        check(&store);
        assert_eq!(store.drop_mod_data(absent), 1);
        check(&store);

        let live = Default::default();
        store.prepare_for_save_with_protected_mods(
            &installed(&[active]),
            &installed(&[protected]),
            Some(&live),
            SaveSweepPolicy::default(),
        );
        assert_eq!(store.actor_entry_count(), 1);
        check(&store);
        let mut loaded = CoSaveStore::from_bytes(&store.to_bytes().unwrap()).unwrap();
        assert_eq!(loaded.entries(), store.entries());
        assert_eq!(loaded.actor_entries(), store.actor_entries());
        loaded.set_mod_total_limit(LIMIT);
        loaded.set_journal_enabled(true);
        store = loaded;
        check(&store);
        store.prepare_for_save(&installed(&MODS), Some(&live), 0);
        assert_eq!(store.actor_entry_count(), 0);
        check(&store);
        store.scoped_mut(protected).unwrap().clear();
        check(&store);
        order.rotate_left(1);
    }
}
