//! Deterministic property-based state-machine and corruption tests for `CoSaveStore`.
//!
//! Verifies lossless binary v3 round-trips across randomized multi-mod / multi-actor mutations,
//! header/body CRC-32 tamper detection across every byte offset, and panic/OOM-free decoding
//! of arbitrary malformed inputs.

use std::collections::BTreeMap;

use fablex_sdk::cosave::{CoSaveStore, COSAVE_MAGIC};

struct SplitMix64(u64);

impl SplitMix64 {
    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn range(&mut self, upper: usize) -> usize {
        if upper == 0 {
            0
        } else {
            (self.next_u64() as usize) % upper
        }
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len];
        for chunk in out.chunks_mut(8) {
            let v = self.next_u64().to_le_bytes();
            let n = chunk.len();
            chunk.copy_from_slice(&v[..n]);
        }
        out
    }
}

#[test]
fn randomized_state_machine_roundtrips_losslessly() {
    let mut rng = SplitMix64::new(0xC05A_7E01_2026_0001);
    let mods = ["alpha_mod", "beta_mod", "gamma_mod", "delta_mod"];
    let slugs = ["hp", "gold", "quest_state", "flags", "blob"];

    for trial in 0..25u64 {
        let mut store = CoSaveStore::new();
        store.set_lineage(u128::from(rng.next_u64()) | (u128::from(rng.next_u64()) << 64));
        store.set_checkpoint(trial + 1);
        store.set_written_unix_ms(1_760_000_000_000 + trial * 1000);
        let mut save_hash = [0u8; 32];
        save_hash.copy_from_slice(&rng.bytes(32));
        store.set_save_hash(Some(save_hash));
        store.set_journal_enabled(trial % 2 == 0);
        store.set_current_frame(trial * 60);

        let mut expected_global: BTreeMap<(String, String), Vec<u8>> = BTreeMap::new();
        let mut expected_actor: BTreeMap<(u64, String, String), Vec<u8>> = BTreeMap::new();

        for step in 0..80 {
            let mod_id = mods[rng.range(mods.len())];
            let slug = slugs[rng.range(slugs.len())];
            let op = rng.range(5);
            match op {
                0 | 1 => {
                    let len = rng.range(128);
                    let payload = rng.bytes(len);
                    store
                        .scoped_mut(mod_id)
                        .unwrap()
                        .set(slug, payload.clone())
                        .unwrap();
                    expected_global.insert((mod_id.to_owned(), slug.to_owned()), payload);
                }
                2 => {
                    let deleted = store.scoped_mut(mod_id).unwrap().delete(slug).unwrap();
                    let was = expected_global
                        .remove(&(mod_id.to_owned(), slug.to_owned()))
                        .is_some();
                    assert_eq!(deleted, was);
                }
                3 => {
                    let actor_id = (rng.range(6) + 1) as u64;
                    let len = rng.range(96);
                    let payload = rng.bytes(len);
                    store
                        .scoped_mut(mod_id)
                        .unwrap()
                        .actor(actor_id)
                        .unwrap()
                        .set(slug, payload.clone())
                        .unwrap();
                    expected_actor.insert((actor_id, mod_id.to_owned(), slug.to_owned()), payload);
                }
                _ => {
                    let actor_id = (rng.range(6) + 1) as u64;
                    let deleted = store
                        .scoped_mut(mod_id)
                        .unwrap()
                        .actor(actor_id)
                        .unwrap()
                        .delete(slug)
                        .unwrap();
                    let was = expected_actor
                        .remove(&(actor_id, mod_id.to_owned(), slug.to_owned()))
                        .is_some();
                    assert_eq!(deleted, was);
                }
            }
            if step % 17 == 0 {
                store
                    .set_mod_schema_version(mod_id, (step as u32) % 7)
                    .unwrap();
            }
        }

        let bytes = store.to_bytes().expect("valid CoSaveStore encodes");
        let reloaded = CoSaveStore::from_bytes(&bytes).expect("encoded CoSaveStore decodes");

        assert_eq!(reloaded.save_hash(), Some(save_hash));
        for mod_id in mods {
            let view = reloaded.scoped(mod_id).unwrap();
            for slug in slugs {
                let actual = view.get(slug).unwrap().map(|b| b.to_vec());
                let expected = expected_global
                    .get(&(mod_id.to_owned(), slug.to_owned()))
                    .cloned();
                assert_eq!(
                    actual, expected,
                    "trial {trial} global mismatch {mod_id}:{slug}"
                );
            }
            for actor_id in 1..=6u64 {
                let aview = view.actor(actor_id).unwrap();
                for slug in slugs {
                    let actual = aview.get(slug).unwrap().map(|b| b.to_vec());
                    let expected = expected_actor
                        .get(&(actor_id, mod_id.to_owned(), slug.to_owned()))
                        .cloned();
                    assert_eq!(
                        actual, expected,
                        "trial {trial} actor mismatch actor={actor_id} {mod_id}:{slug}"
                    );
                }
            }
        }
    }
}

#[test]
fn every_single_byte_corruption_and_truncation_is_rejected() {
    let mut store = CoSaveStore::new();
    store.set_checkpoint(7);
    store
        .scoped_mut("alpha_mod")
        .unwrap()
        .set("state", b"hello-albion".to_vec())
        .unwrap();
    store
        .scoped_mut("beta_mod")
        .unwrap()
        .actor(42)
        .unwrap()
        .set("buff", vec![1, 2, 3, 4, 5])
        .unwrap();
    let encoded = store.to_bytes().unwrap();

    // Every single bit-flip in header or body MUST fail CRC-32 / framing validation.
    for pos in 0..encoded.len() {
        let mut corrupted = encoded.clone();
        corrupted[pos] ^= 0x01;
        assert!(
            CoSaveStore::from_bytes(&corrupted).is_err(),
            "byte flip at offset {pos} / {} was unexpectedly accepted",
            encoded.len()
        );
    }

    // Every prefix truncation must fail cleanly without panicking.
    for cut in 0..encoded.len() {
        assert!(
            CoSaveStore::from_bytes(&encoded[..cut]).is_err(),
            "truncation at {cut} was unexpectedly accepted"
        );
    }
}

#[test]
fn adversarial_fxcs_inputs_never_panic_or_oom() {
    let mut rng = SplitMix64::new(0xC05A_7E02_2026_0002);
    for _ in 0..500 {
        let len = rng.range(512);
        let mut buf = rng.bytes(len);
        if buf.len() >= 4 {
            buf[0..4].copy_from_slice(&COSAVE_MAGIC);
        }
        let _ = CoSaveStore::from_bytes(&buf);
    }
    // Extreme version / header length / entry count fields
    for ver in [0u16, 1, 2, 3, 4, 99, u16::MAX] {
        let mut buf = Vec::new();
        buf.extend_from_slice(&COSAVE_MAGIC);
        buf.extend_from_slice(&ver.to_le_bytes());
        buf.extend_from_slice(&[0xFF; 200]);
        let _ = CoSaveStore::from_bytes(&buf);
    }
}
