//! Synthetic PE32+ fixture builder for tests and the regeneration dry run.
//!
//! Produces tiny, valid x64 PE images from hand-placed bytes, so the resolver and
//! regeneration job can be tested without any game binary. Section `i` is always
//! mapped at RVA `0x1000 + i * 0x10000`, so tests can compute RIP-relative
//! displacements and vtable pointers before building.

const FILE_ALIGN: usize = 0x200;
const HEADERS_SIZE: usize = 0x400;
const E_LFANEW: usize = 0x80;
const OPTIONAL_HEADER_SIZE: usize = 0xF0;

/// Distance between consecutive section RVAs. Sections must be at most this large.
pub const SECTION_STRIDE: u32 = 0x10000;

/// Default preferred image base, matching typical x64 game executables.
pub const DEFAULT_IMAGE_BASE: u64 = 0x1_4000_0000;

/// Section characteristics for code (`CNT_CODE | MEM_EXECUTE | MEM_READ`).
pub const SCN_CODE: u32 = 0x6000_0020;
/// Section characteristics for read-only data (`CNT_INITIALIZED_DATA | MEM_READ`).
pub const SCN_RDATA: u32 = 0x4000_0040;
/// Section characteristics for writable data (`... | MEM_WRITE`).
pub const SCN_DATA: u32 = 0xC000_0040;

/// Returns the RVA section `index` will be mapped at.
#[must_use]
pub const fn section_rva(index: usize) -> u32 {
    0x1000 + index as u32 * SECTION_STRIDE
}

#[derive(Debug, Clone)]
struct Section {
    name: String,
    characteristics: u32,
    data: Vec<u8>,
}

/// Builder for a synthetic PE32+ image.
#[derive(Debug, Clone)]
pub struct PeBuilder {
    image_base: u64,
    sections: Vec<Section>,
    data_dirs: [(u32, u32); 16],
}

impl Default for PeBuilder {
    fn default() -> Self {
        Self::new()
    }
}

fn align(value: usize, to: usize) -> usize {
    value.div_ceil(to) * to
}

impl PeBuilder {
    /// Creates an empty builder with [`DEFAULT_IMAGE_BASE`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            image_base: DEFAULT_IMAGE_BASE,
            sections: Vec::new(),
            data_dirs: [(0, 0); 16],
        }
    }

    /// Sets data directory `index` (for example 3, the exception table) to `rva`/`size`.
    #[must_use]
    pub const fn data_directory(mut self, index: usize, rva: u32, size: u32) -> Self {
        self.data_dirs[index] = (rva, size);
        self
    }

    /// Overrides the preferred image base.
    #[must_use]
    pub const fn image_base(mut self, base: u64) -> Self {
        self.image_base = base;
        self
    }

    /// Appends a section. Panics if `data` exceeds [`SECTION_STRIDE`] or the name is
    /// longer than 8 bytes (fixture misuse).
    #[must_use]
    pub fn section(mut self, name: &str, characteristics: u32, data: Vec<u8>) -> Self {
        assert!(name.len() <= 8, "section name too long");
        assert!(
            data.len() <= SECTION_STRIDE as usize,
            "fixture section too large"
        );
        assert!(
            self.sections.len() < 6,
            "fixture supports at most 6 sections"
        );
        self.sections.push(Section {
            name: name.to_owned(),
            characteristics,
            data,
        });
        self
    }

    fn size_of_image(&self) -> u32 {
        section_rva(self.sections.len())
    }

    fn write_headers(&self, out: &mut [u8], raw_offsets: &[usize]) {
        let put16 =
            |out: &mut [u8], at: usize, v: u16| out[at..at + 2].copy_from_slice(&v.to_le_bytes());
        let put32 =
            |out: &mut [u8], at: usize, v: u32| out[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put16(out, 0, 0x5A4D);
        put32(out, 0x3C, E_LFANEW as u32);
        put32(out, E_LFANEW, 0x0000_4550);
        let fh = E_LFANEW + 4;
        put16(out, fh, 0x8664);
        put16(out, fh + 2, self.sections.len() as u16);
        put16(out, fh + 16, OPTIONAL_HEADER_SIZE as u16);
        put16(out, fh + 18, 0x0022);
        let oh = fh + 20;
        put16(out, oh, 0x020B);
        out[oh + 24..oh + 32].copy_from_slice(&self.image_base.to_le_bytes());
        put32(out, oh + 32, SECTION_STRIDE);
        put32(out, oh + 36, FILE_ALIGN as u32);
        put32(out, oh + 56, self.size_of_image());
        put32(out, oh + 60, HEADERS_SIZE as u32);
        put32(out, oh + 108, 16);
        for (i, (rva, size)) in self.data_dirs.iter().enumerate() {
            put32(out, oh + 112 + i * 8, *rva);
            put32(out, oh + 116 + i * 8, *size);
        }
        let table = oh + OPTIONAL_HEADER_SIZE;
        for (i, s) in self.sections.iter().enumerate() {
            let at = table + i * 40;
            out[at..at + s.name.len()].copy_from_slice(s.name.as_bytes());
            put32(out, at + 8, s.data.len() as u32);
            put32(out, at + 12, section_rva(i));
            put32(out, at + 16, align(s.data.len(), FILE_ALIGN) as u32);
            put32(out, at + 20, raw_offsets[i] as u32);
            put32(out, at + 36, s.characteristics);
        }
    }

    /// Builds the on-disk file layout.
    #[must_use]
    pub fn build_file(&self) -> Vec<u8> {
        let mut raw_offsets = Vec::new();
        let mut cursor = HEADERS_SIZE;
        for s in &self.sections {
            raw_offsets.push(cursor);
            cursor += align(s.data.len(), FILE_ALIGN);
        }
        let mut out = vec![0u8; cursor];
        self.write_headers(&mut out, &raw_offsets);
        for (s, &off) in self.sections.iter().zip(&raw_offsets) {
            out[off..off + s.data.len()].copy_from_slice(&s.data);
        }
        out
    }

    /// Builds the loader-mapped layout (sections at their RVAs).
    #[must_use]
    pub fn build_mapped(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.size_of_image() as usize];
        let mut raw_offsets = Vec::new();
        let mut cursor = HEADERS_SIZE;
        for s in &self.sections {
            raw_offsets.push(cursor);
            cursor += align(s.data.len(), FILE_ALIGN);
        }
        self.write_headers(&mut out, &raw_offsets);
        for (i, s) in self.sections.iter().enumerate() {
            let at = section_rva(i) as usize;
            out[at..at + s.data.len()].copy_from_slice(&s.data);
        }
        out
    }
}

/// Byte buffer helper for laying out fixture sections.
#[derive(Debug, Clone)]
pub struct Blob {
    /// RVA of byte 0 of this blob once mapped.
    pub rva: u32,
    /// Contents.
    pub bytes: Vec<u8>,
}

impl Blob {
    /// Creates a blob of `len` filler bytes (`0xCC`, int3, for code) at `rva`.
    #[must_use]
    pub fn code(rva: u32, len: usize) -> Self {
        Self {
            rva,
            bytes: vec![0xCC; len],
        }
    }

    /// Creates a zero-filled blob of `len` bytes at `rva`.
    #[must_use]
    pub fn data(rva: u32, len: usize) -> Self {
        Self {
            rva,
            bytes: vec![0; len],
        }
    }

    /// Writes `bytes` at offset `at` and returns the RVA written to.
    pub fn put(&mut self, at: usize, bytes: &[u8]) -> u32 {
        self.bytes[at..at + bytes.len()].copy_from_slice(bytes);
        self.rva + at as u32
    }

    /// Writes a little-endian `u32` at offset `at`.
    pub fn put_u32(&mut self, at: usize, v: u32) {
        self.put(at, &v.to_le_bytes());
    }

    /// Writes a little-endian `u64` at offset `at`.
    pub fn put_u64(&mut self, at: usize, v: u64) {
        self.put(at, &v.to_le_bytes());
    }

    /// Encodes `lea rcx, [rip+disp32]` at offset `at` pointing to `target_rva`.
    pub fn put_lea_rcx(&mut self, at: usize, target_rva: u32) -> u32 {
        let insn = self.rva + at as u32;
        let disp = i64::from(target_rva) - (i64::from(insn) + 7);
        let mut b = vec![0x48, 0x8D, 0x0D];
        b.extend_from_slice(&(disp as i32).to_le_bytes());
        self.put(at, &b)
    }

    /// Encodes `call rel32` at offset `at` targeting `target_rva`.
    pub fn put_call(&mut self, at: usize, target_rva: u32) -> u32 {
        let insn = self.rva + at as u32;
        let disp = i64::from(target_rva) - (i64::from(insn) + 5);
        let mut b = vec![0xE8];
        b.extend_from_slice(&(disp as i32).to_le_bytes());
        self.put(at, &b)
    }

    /// Encodes `mov rax, [rip+disp32]` at offset `at` reading `target_rva`.
    pub fn put_mov_rax_rip(&mut self, at: usize, target_rva: u32) -> u32 {
        let insn = self.rva + at as u32;
        let disp = i64::from(target_rva) - (i64::from(insn) + 7);
        let mut b = vec![0x48, 0x8B, 0x05];
        b.extend_from_slice(&(disp as i32).to_le_bytes());
        self.put(at, &b)
    }

    /// Writes a NUL-terminated string at offset `at`.
    pub fn put_cstr(&mut self, at: usize, s: &str) -> u32 {
        let rva = self.put(at, s.as_bytes());
        self.bytes[at + s.len()] = 0;
        rva
    }

    /// Writes an MSVC x64 RTTI type descriptor + complete object locator + vtable
    /// for `type_name` with the given method RVAs. Returns the vtable RVA.
    ///
    /// Uses `at..at + 0x80 + 8 * methods.len()` of this blob.
    pub fn put_rtti_vtable(
        &mut self,
        at: usize,
        image_base: u64,
        type_name: &str,
        methods: &[u32],
    ) -> u32 {
        // TypeDescriptor at `at`: pVFTable(8), spare(8), name.
        let td = self.rva + at as u32;
        self.put_u64(at, 0);
        self.put_u64(at + 8, 0);
        self.put_cstr(at + 16, type_name);
        // CompleteObjectLocator at at+0x40 (4-aligned).
        let col_at = at + 0x40;
        let col = self.rva + col_at as u32;
        self.put_u32(col_at, 1);
        self.put_u32(col_at + 4, 0);
        self.put_u32(col_at + 8, 0);
        self.put_u32(col_at + 12, td);
        self.put_u32(col_at + 16, 0);
        self.put_u32(col_at + 20, col);
        // Meta pointer then vtable at at+0x60 (8-aligned).
        let meta_at = at + 0x60;
        self.put_u64(meta_at, image_base + u64::from(col));
        for (i, &m) in methods.iter().enumerate() {
            self.put_u64(meta_at + 8 + i * 8, image_base + u64::from(m));
        }
        self.rva + meta_at as u32 + 8
    }
}

/// Code bytes of the sample `player.apply_damage` function prologue.
pub const SAMPLE_APPLY_DAMAGE: &[u8] = &[
    0x48, 0x89, 0x5C, 0x24, 0x08, 0x57, 0x48, 0x83, 0xEC, 0x20, 0x8B, 0xFA,
];

/// One variant of the synthetic sample game, with the RVAs a correct resolver must
/// produce for each sample ID.
#[derive(Debug, Clone)]
pub struct SampleGame {
    /// The image builder (call [`PeBuilder::build_file`] or [`PeBuilder::build_mapped`]).
    pub builder: PeBuilder,
    /// Expected RVA per sample ID.
    pub expected: Vec<(&'static str, u32)>,
}

/// Builds a synthetic "game" whose code is shifted by `shift` bytes, simulating a
/// patch that moves every function. `drop_damage_string` removes the
/// `ApplyDamage` string, simulating a patch that breaks one signature. With
/// `break_spawn` the `world.spawn_item` pattern is duplicated, so it turns ambiguous.
#[must_use]
pub fn sample_game(shift: usize, drop_damage_string: bool, break_spawn: bool) -> SampleGame {
    let mut text = Blob::code(section_rva(0), 0x3000);
    let mut rdata = Blob::data(section_rva(1), 0x1000);
    let data = Blob::data(section_rva(2), 0x200);

    // player.apply_damage: unique prologue, references "ApplyDamage" 0x20 bytes in.
    let apply_damage = text.put(0x100 + shift, SAMPLE_APPLY_DAMAGE);
    if !drop_damage_string {
        let s = rdata.put_cstr(0x10, "ApplyDamage");
        text.put_lea_rcx(0x120 + shift, s);
    }

    // player.get_health: reached through a call site `40 53 48 83 EC 20 E8 rel32`.
    let get_health = text.put(0x800 + shift, &[0x8B, 0x81, 0x30, 0x01, 0x00, 0x00, 0xC3]);
    text.put(0x400 + shift, &[0x40, 0x53, 0x48, 0x83, 0xEC, 0x20]);
    text.put_call(0x406 + shift, get_health);

    // world.player_singleton: a global read via `48 83 EC 28 48 8B 05 disp32`.
    let singleton = data.rva + 0x40;
    text.put(0x500 + shift, &[0x48, 0x83, 0xEC, 0x28]);
    text.put_mov_rax_rip(0x504 + shift, singleton);

    // world.spawn_item: unique byte pattern unless `break_spawn`.
    let spawn = text.put(
        0xA00 + shift,
        &[0x48, 0x8B, 0xC4, 0x55, 0x41, 0x56, 0x41, 0x57],
    );
    if break_spawn {
        text.put(
            0xC00 + shift,
            &[0x48, 0x8B, 0xC4, 0x55, 0x41, 0x56, 0x41, 0x57],
        );
    }

    // player.on_hit: slot 1 of PlayerCharacter's primary vtable.
    let on_hit = text.put(0x900 + shift, &[0x48, 0x83, 0xEC, 0x48, 0xC3]);
    rdata.put_rtti_vtable(
        0x100,
        DEFAULT_IMAGE_BASE,
        ".?AVPlayerCharacter@@",
        &[apply_damage, on_hit],
    );

    let builder = PeBuilder::new()
        .section(".text", SCN_CODE, text.bytes)
        .section(".rdata", SCN_RDATA, rdata.bytes)
        .section(".data", SCN_DATA, data.bytes);
    SampleGame {
        builder,
        expected: vec![
            ("player.apply_damage", apply_damage),
            ("player.get_health", get_health),
            ("player.on_hit", on_hit),
            ("world.player_singleton", singleton),
            ("world.spawn_item", spawn),
        ],
    }
}

/// The ID table that describes [`sample_game`], with no known builds.
#[must_use]
pub fn sample_table_json() -> &'static str {
    r#"{
  "format": 1,
  "game": "fable",
  "table_version": 1,
  "ids": {
    "player.apply_damage": {
      "kind": "function",
      "description": "Applies a damage packet to a character",
      "signatures": [
        { "kind": "string_ref", "string": "ApplyDamage", "offset": -32 },
        { "kind": "pattern", "pattern": "48 89 5C 24 ?? 57 48 83 EC 20 8B FA" }
      ]
    },
    "player.get_health": {
      "kind": "function",
      "signatures": [
        { "kind": "pattern", "pattern": "40 53 48 83 EC 20 E8", "offset": 6, "rip": { "disp_at": 1, "insn_len": 5 } }
      ]
    },
    "player.on_hit": {
      "kind": "function",
      "signatures": [
        { "kind": "vtable_slot", "type_name": ".?AVPlayerCharacter@@", "slot": 1 }
      ]
    },
    "world.player_singleton": {
      "kind": "data",
      "signatures": [
        { "kind": "pattern", "pattern": "48 83 EC 28 48 8B 05", "offset": 4, "rip": { "disp_at": 3, "insn_len": 7 } }
      ]
    },
    "world.spawn_item": {
      "kind": "function",
      "signatures": [
        { "kind": "pattern", "pattern": "48 8B C4 55 41 56 41 57" }
      ]
    }
  }
}
"#
}
