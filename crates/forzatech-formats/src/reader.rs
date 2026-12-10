//! Panic-free checked byte-slice reader and safe allocation bounds helpers.

use serde::{Deserialize, Serialize};

use crate::error::FormatError;

/// Byte order of a binary container or table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Endianness {
    /// Little-endian byte order (canonical for PC x64 ForzaTech assets).
    Little,
    /// Big-endian byte order (legacy / console / fixture bundles).
    Big,
}

/// Checked cursor over an immutable byte slice that never panics on out-of-bounds reads.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ByteReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    /// Creates a new reader positioned at byte offset `0`.
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    /// Returns the current cursor offset.
    pub(crate) fn position(&self) -> usize {
        self.pos
    }

    /// Moves the cursor to `offset`, failing if `offset > self.data.len()`.
    pub(crate) fn set_position(
        &mut self,
        offset: usize,
        context: &'static str,
    ) -> Result<(), FormatError> {
        if offset > self.data.len() {
            return Err(FormatError::Truncated {
                context,
                offset,
                needed: 0,
                available: self.data.len(),
            });
        }
        self.pos = offset;
        Ok(())
    }

    /// Returns the number of unread bytes remaining.
    pub(crate) fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    /// Returns a checked subslice at `offset..offset + len` without moving the cursor.
    pub(crate) fn slice_at(
        &self,
        offset: usize,
        len: usize,
        context: &'static str,
    ) -> Result<&'a [u8], FormatError> {
        let end = offset
            .checked_add(len)
            .ok_or_else(|| FormatError::BoundsOverflow {
                context,
                detail: format!("offset {offset} + length {len} overflowed usize"),
            })?;
        self.data.get(offset..end).ok_or(FormatError::Truncated {
            context,
            offset,
            needed: len,
            available: self.data.len().saturating_sub(offset),
        })
    }

    /// Reads `len` bytes from the current position and advances the cursor.
    pub(crate) fn read_bytes(
        &mut self,
        len: usize,
        context: &'static str,
    ) -> Result<&'a [u8], FormatError> {
        let slice = self.slice_at(self.pos, len, context)?;
        self.pos += len;
        Ok(slice)
    }

    /// Reads a fixed-size byte array `[u8; N]` and advances the cursor.
    pub(crate) fn read_array<const N: usize>(
        &mut self,
        context: &'static str,
    ) -> Result<[u8; N], FormatError> {
        let slice = self.read_bytes(N, context)?;
        let mut out = [0u8; N];
        out.copy_from_slice(slice);
        Ok(out)
    }

    /// Reads a single `u8`.
    pub(crate) fn read_u8(&mut self, context: &'static str) -> Result<u8, FormatError> {
        let [b] = self.read_array::<1>(context)?;
        Ok(b)
    }

    /// Reads a little-endian `u16`.
    pub(crate) fn read_u16_le(&mut self, context: &'static str) -> Result<u16, FormatError> {
        Ok(u16::from_le_bytes(self.read_array::<2>(context)?))
    }

    /// Reads a big-endian `u16`.
    pub(crate) fn read_u16_be(&mut self, context: &'static str) -> Result<u16, FormatError> {
        Ok(u16::from_be_bytes(self.read_array::<2>(context)?))
    }

    /// Reads a `u16` in the specified byte order.
    pub(crate) fn read_u16(
        &mut self,
        endian: Endianness,
        context: &'static str,
    ) -> Result<u16, FormatError> {
        match endian {
            Endianness::Little => self.read_u16_le(context),
            Endianness::Big => self.read_u16_be(context),
        }
    }

    /// Reads a little-endian `i32`.
    pub(crate) fn read_i32_le(&mut self, context: &'static str) -> Result<i32, FormatError> {
        Ok(i32::from_le_bytes(self.read_array::<4>(context)?))
    }

    /// Reads a little-endian `u32`.
    pub(crate) fn read_u32_le(&mut self, context: &'static str) -> Result<u32, FormatError> {
        Ok(u32::from_le_bytes(self.read_array::<4>(context)?))
    }

    /// Reads a big-endian `u32`.
    pub(crate) fn read_u32_be(&mut self, context: &'static str) -> Result<u32, FormatError> {
        Ok(u32::from_be_bytes(self.read_array::<4>(context)?))
    }

    /// Reads a `u32` in the specified byte order.
    pub(crate) fn read_u32(
        &mut self,
        endian: Endianness,
        context: &'static str,
    ) -> Result<u32, FormatError> {
        match endian {
            Endianness::Little => self.read_u32_le(context),
            Endianness::Big => self.read_u32_be(context),
        }
    }

    /// Reads a little-endian `u64`.
    pub(crate) fn read_u64_le(&mut self, context: &'static str) -> Result<u64, FormatError> {
        Ok(u64::from_le_bytes(self.read_array::<8>(context)?))
    }

    /// Reads a little-endian `f32`.
    pub(crate) fn read_f32_le(&mut self, context: &'static str) -> Result<f32, FormatError> {
        Ok(f32::from_le_bytes(self.read_array::<4>(context)?))
    }

    /// Advances the cursor by `len` bytes after checking bounds.
    pub(crate) fn skip(&mut self, len: usize, context: &'static str) -> Result<(), FormatError> {
        let _ = self.read_bytes(len, context)?;
        Ok(())
    }
}

/// Validates an untrusted item count against both a hard cap and available input bytes,
/// returning a bounded initial `Vec::with_capacity` hint to prevent OOM DoS.
pub(crate) fn checked_capacity(
    count: usize,
    min_elem_bytes: usize,
    available_bytes: usize,
    max_count: usize,
    context: &'static str,
) -> Result<usize, FormatError> {
    if count > max_count {
        return Err(FormatError::BoundsOverflow {
            context,
            detail: format!("item count {count} exceeds safety cap {max_count}"),
        });
    }
    let min_total =
        count
            .checked_mul(min_elem_bytes)
            .ok_or_else(|| FormatError::BoundsOverflow {
                context,
                detail: format!(
                    "byte size overflow for {count} items of min {min_elem_bytes} bytes"
                ),
            })?;
    if min_total > available_bytes {
        return Err(FormatError::Truncated {
            context,
            offset: 0,
            needed: min_total,
            available: available_bytes,
        });
    }
    Ok(count.min(4096))
}

/// Encodes bytes into a lowercase hexadecimal string.
pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

/// Formats a 16-byte Microsoft GUID in canonical `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx` form.
pub(crate) fn format_guid(bytes: [u8; 16]) -> String {
    let d1 = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let d2 = u16::from_le_bytes([bytes[4], bytes[5]]);
    let d3 = u16::from_le_bytes([bytes[6], bytes[7]]);
    format!(
        "{d1:08x}-{d2:04x}-{d3:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

/// Renders a 4-byte 4CC tag as printable ASCII when possible, or hex `0xXXXXXXXX` otherwise.
pub(crate) fn format_fourcc(tag: [u8; 4]) -> String {
    if tag.iter().all(|&b| (0x20..=0x7E).contains(&b)) {
        String::from_utf8(tag.to_vec()).unwrap_or_else(|_| format!("0x{}", hex_encode(&tag)))
    } else {
        format!("0x{}", hex_encode(&tag))
    }
}
