//! Deterministic, zero-dependency parser fuzz & mutation tests for `forzatech-formats`.
//!
//! Ensures every binary format parser handles arbitrary, truncated, header-seeded, and
//! extreme-length adversarial payloads without panicking or attempting unbounded allocations.

use forzatech_formats::{
    detect_format, inspect_bytes, inspect_slt_bytes, parse_dds, parse_materialbin, parse_minizip,
    parse_modelbin, parse_shaderbin, parse_str_table_summary, parse_swatchbin, parse_zip_archive,
    BxmlAttribute, BxmlDocument, BxmlNode,
};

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

    fn fill_bytes(&mut self, buf: &mut [u8]) {
        for chunk in buf.chunks_mut(8) {
            let v = self.next_u64().to_le_bytes();
            let n = chunk.len();
            chunk.copy_from_slice(&v[..n]);
        }
    }

    fn range(&mut self, upper: usize) -> usize {
        if upper == 0 {
            0
        } else {
            (self.next_u64() as usize) % upper
        }
    }
}

fn exercise_all_parsers(data: &[u8]) {
    let _ = detect_format(data, None);
    let _ = inspect_bytes(data, None);
    let _ = BxmlDocument::from_bytes(data);
    let _ = parse_modelbin(data);
    let _ = parse_swatchbin(data, false);
    let _ = parse_swatchbin(data, true);
    let _ = parse_materialbin(data);
    let _ = parse_shaderbin(data);
    let _ = parse_zip_archive(data);
    let _ = parse_minizip(data);
    let _ = parse_str_table_summary(data);
    let _ = inspect_slt_bytes(data);
    let _ = parse_dds(data);
}

#[test]
fn random_byte_streams_never_panic_any_parser() {
    let mut rng = SplitMix64::new(0xFA81_E001_2026_0001);
    exercise_all_parsers(&[]);
    for len in 1..=64 {
        let mut buf = vec![0u8; len];
        rng.fill_bytes(&mut buf);
        exercise_all_parsers(&buf);
    }
    for _ in 0..400 {
        let len = rng.range(2048);
        let mut buf = vec![0u8; len];
        rng.fill_bytes(&mut buf);
        exercise_all_parsers(&buf);
    }
}

#[test]
fn magic_seeded_and_extreme_count_payloads_never_panic_or_oom() {
    let mut rng = SplitMix64::new(0xFA81_E002_2026_0002);
    let magics: &[&[u8]] = &[
        b"BXML",
        b"Grub",
        b"TXCB",
        b"TXCH",
        b"MATL",
        b"MATI",
        b"DXBC",
        b"SHDR",
        b"DXIL",
        b"PK\x03\x04",
        b"PK\x05\x06",
        b"PGZP",
        b"FSTR",
        b"LSBL",
        b"LSB2",
        b"DDS ",
        b"SQLite format 3\0",
    ];
    let extreme_words: &[u32] = &[0, 1, 2, 0xFFFF, 0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFFF];

    for &magic in magics {
        // Pure magic prefix only
        exercise_all_parsers(magic);

        // Magic followed by adversarial extreme length/count words
        for &w in extreme_words {
            let mut buf = Vec::with_capacity(magic.len() + 64);
            buf.extend_from_slice(magic);
            for _ in 0..16 {
                buf.extend_from_slice(&w.to_le_bytes());
            }
            exercise_all_parsers(&buf);
        }

        // Magic followed by randomized fuzz payloads
        for _ in 0..32 {
            let extra = rng.range(512);
            let mut buf = vec![0u8; magic.len() + extra];
            buf[..magic.len()].copy_from_slice(magic);
            rng.fill_bytes(&mut buf[magic.len()..]);
            exercise_all_parsers(&buf);
        }
    }
}

#[test]
fn bxml_roundtrip_and_single_byte_mutations_are_panic_free() {
    let item = BxmlNode {
        tag: "Item".to_owned(),
        attributes: vec![
            BxmlAttribute::new("id", "sword_iron"),
            BxmlAttribute::new("price", "250"),
            BxmlAttribute::new("weight", "3.5"),
            BxmlAttribute::new("unique", "false"),
        ],
        children: Vec::new(),
        extra_flags: 0,
    };
    let root = BxmlNode {
        tag: "Economy".to_owned(),
        attributes: Vec::new(),
        children: vec![item],
        extra_flags: 0,
    };
    let doc = BxmlDocument::new(root);
    let encoded = doc.to_bytes().expect("synthetic BxmlDocument encodes");
    let decoded = BxmlDocument::from_bytes(&encoded).expect("valid BxmlDocument decodes");
    assert_eq!(decoded, doc);

    // Every prefix truncation must fail cleanly or parse without panicking.
    for cut in 0..encoded.len() {
        let _ = BxmlDocument::from_bytes(&encoded[..cut]);
    }

    // Mutate every single byte position deterministically.
    let mut rng = SplitMix64::new(0xB411_0003);
    for pos in 0..encoded.len() {
        let mut mutated = encoded.clone();
        mutated[pos] ^= 0xFF;
        let _ = BxmlDocument::from_bytes(&mutated);
        mutated[pos] = (rng.next_u64() & 0xFF) as u8;
        let _ = BxmlDocument::from_bytes(&mutated);
    }
}
