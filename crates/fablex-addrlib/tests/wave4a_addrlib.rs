//! Integration tests for `#297` (mid-function refusal) and `#289` (`VerifiedOnce` batched
//! startup resolution with zero full passes on repeat launches).

use std::collections::BTreeMap;
use std::time::Instant;

use fablex_addrlib::resolver::{resolve_with_policy, CacheFile, ResolvePolicy, CACHE_FORMAT};
use fablex_addrlib::testing::{patch_pair, section_rva, Blob, PeBuilder, SCN_CODE, SCN_RDATA};
use fablex_addrlib::{
    resolve, BuildEntry, IdEntry, IdKind, IdTable, PeImage, ResolveOptions, ResolvedSource, Rva,
    Signature,
};
use sledgehammer_scan::BytePattern;
use tempfile::tempdir;

const SHA_OLD: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const SHA_NEW: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const SHA_SYNTH: &str = "3333333333333333333333333333333333333333333333333333333333333333";

fn pdata_bytes(entries: &[(u32, u32)], unwind_rva: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(entries.len() * 12);
    for &(begin, end) in entries {
        out.extend_from_slice(&begin.to_le_bytes());
        out.extend_from_slice(&end.to_le_bytes());
        out.extend_from_slice(&unwind_rva.to_le_bytes());
    }
    out
}

fn table_with_old_build_listed(pair: &fablex_addrlib::testing::PatchPair) -> IdTable {
    let mut table = IdTable::from_json(&pair.table_json).expect("patch_pair table json");
    let mut old_build = BuildEntry::default();
    for &(id, rva) in &pair.old_rvas {
        old_build.offsets.insert(id.to_owned(), Rva(rva));
    }
    table.builds.insert(SHA_OLD.to_owned(), old_build);
    table
}

/// `#297` test 1: on `patch_pair()`, when the table lists only the old build, `game.zeta`
/// (which shifted 4 bytes before its string ref) is refused as mid-function instead of
/// resolving inside the function, while `game.gamma` still resolves.
#[test]
fn issue297_patch_pair_refuses_mid_function_zeta_and_resolves_gamma() {
    let pair = patch_pair();
    let table = table_with_old_build_listed(&pair);
    let new_img = PeImage::from_file_bytes(&pair.new).unwrap();

    let res = resolve(&table, SHA_NEW, &new_img, &ResolveOptions::default());
    assert!(!res.known_build);
    assert!(
        res.rva("game.gamma").is_some(),
        "game.gamma should still resolve on the new build: {:?}",
        res.failed
    );
    let zeta_fail = res
        .failed
        .get("game.zeta")
        .expect("game.zeta must fail instead of resolving mid-function");
    let summary = zeta_fail.summary();
    assert!(
        summary.contains("not a function start"),
        "expected mid-function message, got: {summary}"
    );
    assert!(
        summary.contains("FX-E302"),
        "expected FX-E302 tag on mid-function refusal, got: {summary}"
    );
}

/// `#297` test 2: a scan cache file written by an older version holding a mid-function RVA
/// is refused on the next launch instead of being served.
#[test]
fn issue297_stale_cache_holding_mid_function_rva_is_refused() {
    let pair = patch_pair();
    let table = table_with_old_build_listed(&pair);
    let new_img = PeImage::from_file_bytes(&pair.new).unwrap();

    let tmp = tempdir().unwrap();
    let cache_dir = tmp.path().join("addrlib");
    std::fs::create_dir_all(&cache_dir).unwrap();

    // Find `game.zeta`'s true function start on the new build and plant `start + 4` in cache.
    let zeta_start = pair
        .new_rvas
        .iter()
        .find(|(id, _)| *id == "game.zeta")
        .map(|(_, rva)| *rva)
        .expect("game.zeta in new_rvas");
    let mut offsets = BTreeMap::new();
    offsets.insert("game.zeta".to_owned(), Rva(zeta_start + 4));
    let stale_cache = CacheFile {
        format: CACHE_FORMAT,
        exe_sha256: SHA_NEW.to_owned(),
        table_fingerprint: table.anchors().fingerprint(),
        offsets,
        failed: BTreeMap::new(),
    };
    std::fs::write(
        cache_dir.join(format!("{SHA_NEW}.json")),
        serde_json::to_string_pretty(&stale_cache).unwrap(),
    )
    .unwrap();

    let opts = ResolveOptions {
        runtime_dir: Some(tmp.path().to_path_buf()),
        ignore_cache: false,
    };
    let res = resolve(&table, SHA_NEW, &new_img, &opts);
    assert!(
        res.rva("game.zeta").is_none(),
        "mid-function cached RVA must never be served"
    );
    assert!(res.failed.contains_key("game.zeta"));
}

/// `#297` tests 3 & 4:
/// - A leaf function without a `.pdata` unwind entry still resolves.
/// - An ID with two signatures where sig #0 lands mid-function and sig #1 lands on the true
///   function start resolves to the true function start (sig #0 fails `kind.check` cleanly).
#[test]
fn issue297_leaf_function_resolves_and_second_sig_wins_over_mid_function_first_sig() {
    let text_rva = section_rva(0);
    let rdata_rva = section_rva(1);
    let pdata_rva = section_rva(2);
    let mut text = Blob::code(text_rva, 0x1000);
    let mut rdata = Blob::data(rdata_rva, 0x1000);

    // Function 1: leaf function (NOT listed in .pdata).
    let leaf_bytes: [u8; 10] = [0xB8, 0x37, 0x13, 0x00, 0x00, 0x83, 0xC0, 0x01, 0xC3, 0x90];
    let leaf_rva = text.put(0x100, &leaf_bytes);

    // Function 2: covered by `.pdata` `[fn2_start, fn2_start + 0x40)`.
    // Four extra bytes sit before the `lea` so sig #0 (with stale offset -12) lands at
    // `fn2_start + 4` (mid-function), while sig #1 (start pattern) matches `fn2_start`.
    let fn2_start_bytes: [u8; 16] = [
        0x48, 0x89, 0x5C, 0x24, 0x18, 0x57, 0x48, 0x83, 0xEC, 0x30, 0x0F, 0x1F, 0x44, 0x00, 0x00,
        0x90,
    ];
    let fn2_rva = text.put(0x200, &fn2_start_bytes);
    let msg_rva = rdata.put_cstr(0x40, "TwoSigTargetAnchor");
    text.put_lea_rcx(0x210, msg_rva);
    text.put(0x217, &[0x48, 0x83, 0xC4, 0x30, 0x5F, 0xC3]);

    let unwind_rva = rdata.put(0xF00, &[0x01, 0x00, 0x00, 0x00]);
    let pdata = pdata_bytes(&[(fn2_rva, fn2_rva + 0x40)], unwind_rva);
    let pdata_len = pdata.len() as u32;
    let bytes = PeBuilder::new()
        .section(".text", SCN_CODE, text.bytes)
        .section(".rdata", SCN_RDATA, rdata.bytes)
        .section(".pdata", SCN_RDATA, pdata)
        .data_directory(3, pdata_rva, pdata_len)
        .build_file();
    let img = PeImage::from_file_bytes(&bytes).unwrap();

    let mut table = IdTable::new("fable");
    table.ids.insert(
        "test.leaf_fn".into(),
        IdEntry {
            kind: IdKind::Function,
            tier: Some(fablex_addrlib::IdTier::Boot),
            description: "leaf".into(),
            signatures: vec![Signature::Pattern {
                pattern: BytePattern::parse("B8 37 13 00 00 83 C0 01 C3").unwrap(),
                offset: 0,
                rip: None,
            }],
            path_arg: None,
            field: None,
            prototype: None,
            success_return: None,
        },
    );
    table.ids.insert(
        "test.fallback_fn".into(),
        IdEntry {
            kind: IdKind::Function,
            tier: None,
            description: "two-sig fallback".into(),
            signatures: vec![
                // Stale offset -12 from 0x210 -> lands at 0x204 (inside fn2, NOT start 0x200).
                Signature::StringRef {
                    string: "TwoSigTargetAnchor".into(),
                    offset: -12,
                    rip: None,
                },
                // Start pattern matches exact start 0x200.
                Signature::Pattern {
                    pattern: BytePattern::parse("48 89 5C 24 18 57 48 83 EC 30 0F 1F 44 00 00")
                        .unwrap(),
                    offset: 0,
                    rip: None,
                },
            ],
            path_arg: None,
            field: None,
            prototype: None,
            success_return: None,
        },
    );

    let res = resolve(&table, SHA_NEW, &img, &ResolveOptions::default());
    assert_eq!(res.rva("test.leaf_fn"), Some(Rva(leaf_rva)));
    assert_eq!(
        res.rva("test.fallback_fn"),
        Some(Rva(fn2_rva)),
        "second signature at function start should win over mid-function first signature: {:?}",
        res.failed
    );
    assert_eq!(
        res.resolved["test.fallback_fn"].source,
        ResolvedSource::Scan { signature: 1 }
    );
}

/// Builds a synthetic PE64 image and an `IdTable` containing `count` two-signature function
/// IDs (one unique byte pattern + one unique `string_ref` each), optionally listing the build.
fn build_many_two_sig_ids(
    count: usize,
    list_build: bool,
    sha: &str,
) -> (Vec<u8>, IdTable, BTreeMap<String, Rva>) {
    let text_rva = section_rva(0);
    let rdata_rva = section_rva(1);
    let pdata_rva = section_rva(2);
    let stride = 0x40usize;
    let text_len = ((count + 2) * stride).next_multiple_of(0x1000);
    let rdata_len = ((count + 2) * 0x40).next_multiple_of(0x1000);

    let mut text = Blob::code(text_rva, text_len);
    let mut rdata = Blob::data(rdata_rva, rdata_len);
    let mut pdata_entries = Vec::with_capacity(count);
    let mut table = IdTable::new("fable");
    let mut expected = BTreeMap::new();
    let mut build_entry = BuildEntry::default();

    for i in 0..count {
        let fn_off = 0x40 + i * stride;
        let lo = (i & 0xFF) as u8;
        let hi = ((i >> 8) & 0xFF) as u8;
        // Unique 12-byte prologue for function `i`
        let prologue: [u8; 12] = [
            0x48, 0x83, 0xEC, 0x28, 0xB8, lo, hi, 0xA5, 0x5A, 0x48, 0x89, 0xC8,
        ];
        let fn_rva = text.put(fn_off, &prologue);
        let label = format!("FableExtSyntheticAnchor_{i:04}");
        let str_rva = rdata.put_cstr(0x20 + i * 0x30, &label);
        text.put_lea_rcx(fn_off + 12, str_rva);
        text.put(fn_off + 19, &[0x48, 0x83, 0xC4, 0x28, 0xC3]);

        pdata_entries.push((fn_rva, fn_rva + 0x20));

        let id = format!("bench.fn_{i:04}");
        let pat = format!("48 83 EC 28 B8 {lo:02X} {hi:02X} A5 5A 48 89 C8");
        table.ids.insert(
            id.clone(),
            IdEntry {
                kind: IdKind::Function,
                tier: None,
                description: format!("synthetic #{i}"),
                signatures: vec![
                    Signature::Pattern {
                        pattern: BytePattern::parse(&pat).unwrap(),
                        offset: 0,
                        rip: None,
                    },
                    Signature::StringRef {
                        string: label,
                        offset: -12,
                        rip: None,
                    },
                ],
                path_arg: None,
                field: None,
                prototype: None,
                success_return: None,
            },
        );
        expected.insert(id.clone(), Rva(fn_rva));
        build_entry.offsets.insert(id, Rva(fn_rva));
    }

    if list_build {
        table.builds.insert(sha.to_owned(), build_entry);
    }

    let unwind_rva = rdata.put(0x00, &[0x01, 0x00, 0x00, 0x00]);
    let pdata = pdata_bytes(&pdata_entries, unwind_rva);
    let pdata_len = pdata.len() as u32;
    let bytes = PeBuilder::new()
        .section(".text", SCN_CODE, text.bytes)
        .section(".rdata", SCN_RDATA, rdata.bytes)
        .section(".pdata", SCN_RDATA, pdata)
        .data_directory(3, pdata_rva, pdata_len)
        .build_file();
    (bytes, table, expected)
}

/// `#289`: 50 and 200 two-signature IDs on a listed build:
/// - First launch runs the full agreement check in a single batched pass.
/// - Repeat launch with `VerifiedOnce` performs **zero full passes** and resolves identical RVAs.
/// - Mutating a byte at a resolved address between launches starts a new search for that ID. It
///   resolves only while a signature still finds it (`#390`).
/// - Changing the table fingerprint triggers one full check, then zero full passes again.
#[test]
fn issue289_verified_once_zero_full_passes_byte_mutation_and_fingerprint_change() {
    for count in [50usize, 200usize] {
        let tmp = tempdir().unwrap();
        let (bytes, mut table, expected) = build_many_two_sig_ids(count, true, SHA_SYNTH);
        let img = PeImage::from_file_bytes(&bytes).unwrap();
        let opts = ResolveOptions {
            runtime_dir: Some(tmp.path().to_path_buf()),
            ignore_cache: false,
        };

        // First launch: full batched verification (at most 1 code pass + 1 data pass).
        let t0 = Instant::now();
        let (res1, stats1) = resolve_with_policy(
            &table,
            SHA_SYNTH,
            &img,
            &opts,
            ResolvePolicy::VerifiedOnce,
            4,
        );
        let first_ms = t0.elapsed().as_millis();
        assert!(res1.failed.is_empty(), "{:?}", res1.failed);
        assert_eq!(res1.resolved.len(), count);
        assert!(stats1.full_code_passes <= 1, "{stats1:?}");
        assert!(stats1.full_data_passes <= 1, "{stats1:?}");
        for (id, rva) in &expected {
            assert_eq!(res1.rva(id), Some(*rva));
        }

        // Second launch: ZERO full passes!
        let t1 = Instant::now();
        let (res2, stats2) = resolve_with_policy(
            &table,
            SHA_SYNTH,
            &img,
            &opts,
            ResolvePolicy::VerifiedOnce,
            4,
        );
        let second_ms = t1.elapsed().as_millis();
        assert!(res2.failed.is_empty(), "{:?}", res2.failed);
        assert_eq!(
            stats2.total_full_passes(),
            0,
            "repeat launch must perform zero full sweeps: {stats2:?}"
        );
        assert_eq!(res2.resolved.len(), count);
        for (id, rva) in &expected {
            assert_eq!(res2.rva(id), Some(*rva));
        }
        // Budget check (generous for debug builds on CI while guaranteeing sub-second repeat).
        assert!(
            first_ms < 10_000 && second_ms < 2_000,
            "count={count}: first={first_ms}ms second={second_ms}ms"
        );

        // Mutate 1 byte at bench.fn_0000: the check notices and searches again. The start
        // pattern no longer matches, and the string reference still finds the function.
        let mut mutated_bytes = bytes.clone();
        let target_rva = expected["bench.fn_0000"];
        let sec = img.section_for(u64::from(target_rva.0)).unwrap();
        let file_off = (sec.raw_offset + (target_rva.0 - sec.virtual_address)) as usize;
        mutated_bytes[file_off] ^= 0xFF;
        let mutated_img = PeImage::from_file_bytes(&mutated_bytes).unwrap();
        let (res_mut, stats_mut) = resolve_with_policy(
            &table,
            SHA_SYNTH,
            &mutated_img,
            &opts,
            ResolvePolicy::VerifiedOnce,
            4,
        );
        assert_eq!(res_mut.rva("bench.fn_0000"), Some(target_rva));
        assert!(matches!(
            res_mut.resolved["bench.fn_0000"].source,
            fablex_addrlib::ResolvedSource::Scan { .. }
        ));
        assert_eq!(stats_mut.full_code_passes, 1, "{stats_mut:?}");

        // Changing the table fingerprint triggers one full check, then 0 full passes after!
        table.ids.insert(
            "bench.extra_fp".into(),
            IdEntry {
                kind: IdKind::Function,
                tier: None,
                description: "fingerprint bump".into(),
                signatures: table.ids["bench.fn_0000"].signatures.clone(),
                path_arg: None,
                field: None,
                prototype: None,
                success_return: None,
            },
        );
        table
            .builds
            .get_mut(SHA_SYNTH)
            .unwrap()
            .offsets
            .insert("bench.extra_fp".into(), expected["bench.fn_0000"]);
        let (res_fp1, stats_fp1) = resolve_with_policy(
            &table,
            SHA_SYNTH,
            &img,
            &opts,
            ResolvePolicy::VerifiedOnce,
            4,
        );
        assert!(res_fp1.failed.is_empty(), "{:?}", res_fp1.failed);
        assert!(
            stats_fp1.total_full_passes() > 0,
            "new table fingerprint must trigger a fresh full verification"
        );
        let (res_fp2, stats_fp2) = resolve_with_policy(
            &table,
            SHA_SYNTH,
            &img,
            &opts,
            ResolvePolicy::VerifiedOnce,
            4,
        );
        assert!(res_fp2.failed.is_empty());
        assert_eq!(stats_fp2.total_full_passes(), 0);
    }
}

/// `#289`: unlisted build scans once on launch 1, writes cache + verified snapshot, and
/// performs zero full passes on launch 2; a disagreeing stored offset on a listed build is
/// still refused on the first launch.
#[test]
fn issue289_unlisted_build_caches_and_disagreeing_table_offset_is_refused() {
    let tmp = tempdir().unwrap();
    let (bytes, table_unlisted, expected) = build_many_two_sig_ids(50, false, SHA_OLD);
    let img = PeImage::from_file_bytes(&bytes).unwrap();
    let opts = ResolveOptions {
        runtime_dir: Some(tmp.path().to_path_buf()),
        ignore_cache: false,
    };

    let (res1, stats1) = resolve_with_policy(
        &table_unlisted,
        SHA_OLD,
        &img,
        &opts,
        ResolvePolicy::VerifiedOnce,
        4,
    );
    assert!(!res1.known_build);
    assert!(res1.failed.is_empty(), "{:?}", res1.failed);
    assert!(stats1.total_full_passes() > 0);
    assert_eq!(stats1.scanned, 50);

    let (res2, stats2) = resolve_with_policy(
        &table_unlisted,
        SHA_OLD,
        &img,
        &opts,
        ResolvePolicy::VerifiedOnce,
        4,
    );
    assert!(res2.failed.is_empty());
    assert_eq!(stats2.total_full_passes(), 0);
    assert_eq!(stats2.cache_hits, 50);
    for (id, rva) in &expected {
        assert_eq!(res2.rva(id), Some(*rva));
    }

    // Stored offset on a listed build that disagrees with its signatures is still refused on launch 1.
    let tmp2 = tempdir().unwrap();
    let (bytes2, mut table_bad, expected2) = build_many_two_sig_ids(10, true, SHA_NEW);
    let img2 = PeImage::from_file_bytes(&bytes2).unwrap();
    let wrong_rva = expected2["bench.fn_0001"]; // another valid function start, wrong for fn_0000
    table_bad
        .builds
        .get_mut(SHA_NEW)
        .unwrap()
        .offsets
        .insert("bench.fn_0000".into(), wrong_rva);
    let opts2 = ResolveOptions {
        runtime_dir: Some(tmp2.path().to_path_buf()),
        ignore_cache: false,
    };
    let (res_bad, _) = resolve_with_policy(
        &table_bad,
        SHA_NEW,
        &img2,
        &opts2,
        ResolvePolicy::VerifiedOnce,
        4,
    );
    assert!(
        res_bad.rva("bench.fn_0000").is_none(),
        "stored offset disagreeing with signatures must be refused on first launch"
    );
    let err = res_bad.failed["bench.fn_0000"].summary();
    assert!(err.contains("disagrees"), "{err}");
}
