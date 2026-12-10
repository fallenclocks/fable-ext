//! Minimal, bounds-checked PE32+ (x64) image view over file bytes or a mapped image.

use crate::error::AddrlibError;
use crate::rva::Rva;

const IMAGE_DOS_SIGNATURE: u16 = 0x5A4D;
const IMAGE_NT_SIGNATURE: u32 = 0x0000_4550;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const IMAGE_NT_OPTIONAL_HDR64_MAGIC: u16 = 0x020B;
const IMAGE_SCN_CNT_CODE: u32 = 0x0000_0020;
const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const MAX_SECTIONS: usize = 96;

/// How the bytes behind a [`PeImage`] are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeLayout {
    /// Raw EXE file contents as read from disk (sections at `PointerToRawData`).
    File,
    /// The image as mapped by the Windows loader (sections at their RVA).
    Mapped,
}

/// One section header of a PE image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeSection {
    /// Section name, NUL padding stripped (e.g. `.text`).
    pub name: String,
    /// RVA where the section starts once mapped.
    pub virtual_address: u32,
    /// Mapped size of the section.
    pub virtual_size: u32,
    /// File offset of the section's raw data.
    pub raw_offset: u32,
    /// Size of the section's raw data in the file.
    pub raw_size: u32,
    /// Section characteristic flags.
    pub characteristics: u32,
}

impl PeSection {
    /// Returns `true` if the section holds executable code.
    #[must_use]
    pub const fn is_executable(&self) -> bool {
        self.characteristics & (IMAGE_SCN_MEM_EXECUTE | IMAGE_SCN_CNT_CODE) != 0
    }

    /// Returns `true` if `rva` falls inside this section's mapped range.
    #[must_use]
    pub fn contains(&self, rva: u64) -> bool {
        let start = u64::from(self.virtual_address);
        let size = u64::from(self.virtual_size.max(self.raw_size));
        rva >= start && rva < start + size
    }
}

/// Read-only view of a PE32+ image.
#[derive(Debug, Clone)]
pub struct PeImage<'a> {
    data: &'a [u8],
    layout: PeLayout,
    image_base: u64,
    size_of_image: u32,
    sections: Vec<PeSection>,
}

fn read_u16(data: &[u8], at: usize) -> Option<u16> {
    let b = data.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

fn read_u32(data: &[u8], at: usize) -> Option<u32> {
    let b = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_u64(data: &[u8], at: usize) -> Option<u64> {
    let b = data.get(at..at.checked_add(8)?)?;
    let mut arr = [0u8; 8];
    arr.copy_from_slice(b);
    Some(u64::from_le_bytes(arr))
}

impl<'a> PeImage<'a> {
    /// Parses EXE file bytes read from disk.
    pub fn from_file_bytes(data: &'a [u8]) -> Result<Self, AddrlibError> {
        Self::parse(data, PeLayout::File, None)
    }

    /// Parses an image mapped by the loader. `load_base` is the address the module was
    /// actually loaded at, so absolute pointers (vtables) are interpreted against it.
    pub fn from_mapped(data: &'a [u8], load_base: u64) -> Result<Self, AddrlibError> {
        Self::parse(data, PeLayout::Mapped, Some(load_base))
    }

    fn parse(
        data: &'a [u8],
        layout: PeLayout,
        load_base: Option<u64>,
    ) -> Result<Self, AddrlibError> {
        let bad = |why: &str| AddrlibError::InvalidPe(why.to_owned());
        if read_u16(data, 0) != Some(IMAGE_DOS_SIGNATURE) {
            return Err(bad("missing MZ signature"));
        }
        let lfanew = read_u32(data, 0x3C).ok_or_else(|| bad("truncated DOS header"))? as usize;
        if read_u32(data, lfanew) != Some(IMAGE_NT_SIGNATURE) {
            return Err(bad("missing PE signature"));
        }
        let file_header = lfanew + 4;
        if read_u16(data, file_header) != Some(IMAGE_FILE_MACHINE_AMD64) {
            return Err(bad("not an x64 (AMD64) image"));
        }
        let section_count =
            read_u16(data, file_header + 2).ok_or_else(|| bad("truncated file header"))? as usize;
        if section_count == 0 || section_count > MAX_SECTIONS {
            return Err(bad("unreasonable section count"));
        }
        let optional_size =
            read_u16(data, file_header + 16).ok_or_else(|| bad("truncated file header"))? as usize;
        let optional = file_header + 20;
        if read_u16(data, optional) != Some(IMAGE_NT_OPTIONAL_HDR64_MAGIC) {
            return Err(bad("not a PE32+ optional header"));
        }
        let preferred_base =
            read_u64(data, optional + 24).ok_or_else(|| bad("truncated optional header"))?;
        let size_of_image =
            read_u32(data, optional + 56).ok_or_else(|| bad("truncated optional header"))?;

        let table = optional + optional_size;
        let mut sections = Vec::with_capacity(section_count);
        for idx in 0..section_count {
            let at = table + idx * 40;
            let raw_name = data
                .get(at..at + 8)
                .ok_or_else(|| bad("truncated section table"))?;
            let name_len = raw_name.iter().position(|&b| b == 0).unwrap_or(8);
            let field =
                |off: usize| read_u32(data, at + off).ok_or_else(|| bad("truncated section"));
            sections.push(PeSection {
                name: String::from_utf8_lossy(&raw_name[..name_len]).into_owned(),
                virtual_size: field(8)?,
                virtual_address: field(12)?,
                raw_size: field(16)?,
                raw_offset: field(20)?,
                characteristics: field(36)?,
            });
        }

        let image = Self {
            data,
            layout,
            image_base: load_base.unwrap_or(preferred_base),
            size_of_image,
            sections,
        };
        for section in &image.sections {
            if image.section_bytes(section).is_none() {
                return Err(bad(&format!(
                    "section {} lies outside the supplied bytes",
                    section.name
                )));
            }
        }
        Ok(image)
    }

    /// Returns how the underlying bytes are laid out.
    #[must_use]
    pub const fn layout(&self) -> PeLayout {
        self.layout
    }

    /// Returns the base that absolute pointers inside the image are relative to.
    #[must_use]
    pub const fn image_base(&self) -> u64 {
        self.image_base
    }

    /// Returns `SizeOfImage` from the optional header.
    #[must_use]
    pub const fn size_of_image(&self) -> u32 {
        self.size_of_image
    }

    /// Returns all section headers.
    #[must_use]
    pub fn sections(&self) -> &[PeSection] {
        &self.sections
    }

    /// Returns the bytes backing `section`, or `None` if they are out of range.
    #[must_use]
    pub fn section_bytes(&self, section: &PeSection) -> Option<&'a [u8]> {
        let (start, len) = match self.layout {
            PeLayout::File => {
                let len = if section.virtual_size == 0 {
                    section.raw_size
                } else {
                    section.raw_size.min(section.virtual_size)
                };
                (section.raw_offset as usize, len as usize)
            }
            PeLayout::Mapped => (
                section.virtual_address as usize,
                section.virtual_size.max(section.raw_size) as usize,
            ),
        };
        if len == 0 {
            return Some(&[]);
        }
        self.data.get(start..start.checked_add(len)?)
    }

    /// Iterates over executable sections with their bytes.
    pub fn code_sections(&self) -> impl Iterator<Item = (&PeSection, &'a [u8])> + '_ {
        self.sections
            .iter()
            .filter(|s| s.is_executable())
            .filter_map(|s| Some((s, self.section_bytes(s)?)))
    }

    /// Iterates over non-executable (data) sections with their bytes.
    pub fn data_sections(&self) -> impl Iterator<Item = (&PeSection, &'a [u8])> + '_ {
        self.sections
            .iter()
            .filter(|s| !s.is_executable())
            .filter_map(|s| Some((s, self.section_bytes(s)?)))
    }

    /// Returns the section containing `rva`, if any.
    #[must_use]
    pub fn section_for(&self, rva: u64) -> Option<&PeSection> {
        self.sections.iter().find(|s| s.contains(rva))
    }

    /// Returns `true` if `rva` lies inside an executable section.
    #[must_use]
    pub fn is_code(&self, rva: u64) -> bool {
        self.section_for(rva).is_some_and(PeSection::is_executable)
    }

    /// Reads `len` bytes at `rva`. Returns `None` if any byte is outside a section's
    /// backed bytes (e.g. uninitialized `.bss` in a file layout).
    #[must_use]
    pub fn read(&self, rva: Rva, len: usize) -> Option<&'a [u8]> {
        let rva64 = u64::from(rva.0);
        let section = self.section_for(rva64)?;
        let bytes = self.section_bytes(section)?;
        let rel = (rva.0 - section.virtual_address) as usize;
        bytes.get(rel..rel.checked_add(len)?)
    }

    /// Reads a little-endian `i32` at `rva`.
    #[must_use]
    pub fn read_i32(&self, rva: Rva) -> Option<i32> {
        let b = self.read(rva, 4)?;
        Some(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Reads a little-endian `u64` at `rva`.
    #[must_use]
    pub fn read_u64(&self, rva: Rva) -> Option<u64> {
        read_u64(self.read(rva, 8)?, 0)
    }
}
