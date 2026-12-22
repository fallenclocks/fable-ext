//! Read-only LZX decoding for inspection tooling (ZIP compression method `21`).
//!
//! Forza archives tag some ZIP entries with compression method `21`. Community tooling for
//! earlier Forza titles treats this as Microsoft LZX in the Xbox `XMemCompress` "native"
//! framing, which is what this module decodes. The bit-level LZX decoder is the `lzxd` crate;
//! this module adds the framing, size limits and error mapping.
//!
//! # Framing
//!
//! The stream is a sequence of frames, each decoding to at most 32 KiB:
//!
//! ```text
//! 0xFF, uncompressed_len: u16 BE, compressed_len: u16 BE, data   (short or partial frame)
//! compressed_len: u16 BE, data                                    (full 32 KiB frame)
//! ```
//!
//! A full frame decodes to 32 KiB, or to whatever remains of the declared output if less.
//!
//! # Needs in-game verification
//! - Whether Fable's archives use method `21` at all, and with which window size.
//!   [`DEFAULT_LZX_WINDOW`] is `XMemCompress`'s default of 128 KiB.
//! - FH5's method `22` is TransformIT-encrypted Deflate, not LZX. FableExt never decrypts it.

use std::panic::{catch_unwind, AssertUnwindSafe};

use crate::error::FormatError;

pub use lzxd::WindowSize as LzxWindow;

/// Window size used when the caller has no better information (`XMemCompress` default).
pub const DEFAULT_LZX_WINDOW: LzxWindow = LzxWindow::KB128;

/// Uncompressed size of one full LZX frame.
pub const LZX_FRAME_SIZE: usize = 32 * 1024;

/// Decodes an `XMemCompress`-framed LZX stream into exactly `expected_len` bytes.
///
/// `max_output` caps `expected_len` so a hostile size field cannot force a large allocation.
/// Malformed input returns [`FormatError::CorruptArchive`]; the decoder never panics past
/// this function.
pub fn decompress_xmem_lzx(
    input: &[u8],
    expected_len: usize,
    window: LzxWindow,
    max_output: usize,
) -> Result<Vec<u8>, FormatError> {
    if expected_len > max_output {
        return Err(FormatError::BoundsOverflow {
            context: "lzx.expected_len",
            detail: format!(
                "declared uncompressed size {expected_len} exceeds safety cap {max_output} bytes"
            ),
        });
    }

    let mut decoder = lzxd::Lzxd::new(window);
    let mut out = Vec::with_capacity(expected_len.min(64 * 1024 * 1024));
    let mut pos = 0usize;

    while out.len() < expected_len {
        let frame_at = pos;
        let first = *input.get(pos).ok_or(FormatError::Truncated {
            context: "lzx.frame_header",
            offset: pos,
            needed: 1,
            available: 0,
        })?;
        let (frame_out, frame_in) = if first == 0xFF {
            let hdr = input.get(pos + 1..pos + 5).ok_or(FormatError::Truncated {
                context: "lzx.frame_header",
                offset: pos,
                needed: 5,
                available: input.len().saturating_sub(pos),
            })?;
            pos += 5;
            (
                usize::from(u16::from_be_bytes([hdr[0], hdr[1]])),
                usize::from(u16::from_be_bytes([hdr[2], hdr[3]])),
            )
        } else {
            let hdr = input.get(pos..pos + 2).ok_or(FormatError::Truncated {
                context: "lzx.frame_header",
                offset: pos,
                needed: 2,
                available: input.len().saturating_sub(pos),
            })?;
            pos += 2;
            let remaining = expected_len - out.len();
            (
                LZX_FRAME_SIZE.min(remaining),
                usize::from(u16::from_be_bytes([hdr[0], hdr[1]])),
            )
        };

        if frame_out == 0 || frame_out > LZX_FRAME_SIZE {
            return Err(FormatError::CorruptArchive {
                context: "lzx.frame_header",
                detail: format!(
                    "frame at offset {frame_at} declares {frame_out} output bytes (must be 1..={LZX_FRAME_SIZE})"
                ),
            });
        }
        if frame_out > expected_len - out.len() {
            return Err(FormatError::CorruptArchive {
                context: "lzx.frame_header",
                detail: format!(
                    "frame at offset {frame_at} would decode past the declared size {expected_len}"
                ),
            });
        }
        let data = input
            .get(pos..pos + frame_in)
            .ok_or(FormatError::Truncated {
                context: "lzx.frame_data",
                offset: pos,
                needed: frame_in,
                available: input.len().saturating_sub(pos),
            })?;
        pos += frame_in;

        // `lzxd` is not hardened against hostile input; contain any panic it raises.
        let decoded = catch_unwind(AssertUnwindSafe(|| {
            decoder
                .decompress_next(data, frame_out)
                .map(<[u8]>::to_vec)
                .map_err(|e| e.to_string())
        }))
        .map_err(|_| FormatError::CorruptArchive {
            context: "lzx.decode",
            detail: format!("decoder rejected frame at offset {frame_at}"),
        })?
        .map_err(|detail| FormatError::CorruptArchive {
            context: "lzx.decode",
            detail: format!("frame at offset {frame_at}: {detail}"),
        })?;
        if decoded.len() != frame_out {
            return Err(FormatError::CorruptArchive {
                context: "lzx.decode",
                detail: format!(
                    "frame at offset {frame_at} decoded to {} bytes, expected {frame_out}",
                    decoded.len()
                ),
            });
        }
        out.extend_from_slice(&decoded);
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Wraps `lzxc` chunks in XMemCompress framing, using the short-frame form for the tail.
    fn xmem_compress(data: &[u8], window: lzxc::WindowSize) -> Vec<u8> {
        let mut enc = lzxc::Encoder::new(window);
        let mut out = Vec::new();
        for chunk in data.chunks(LZX_FRAME_SIZE) {
            let compressed = enc.encode_chunk(chunk);
            if chunk.len() == LZX_FRAME_SIZE {
                out.extend_from_slice(&(compressed.len() as u16).to_be_bytes());
            } else {
                out.push(0xFF);
                out.extend_from_slice(&(chunk.len() as u16).to_be_bytes());
                out.extend_from_slice(&(compressed.len() as u16).to_be_bytes());
            }
            out.extend_from_slice(&compressed);
        }
        out
    }

    fn sample(len: usize) -> Vec<u8> {
        let words = [
            &b"forza "[..],
            b"fable ",
            b"albion ",
            b"hero ",
            b"\x00\x01\x02",
        ];
        let mut seed = 0x1234_5678u32;
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            out.extend_from_slice(words[(seed >> 16) as usize % words.len()]);
        }
        out.truncate(len);
        out
    }

    #[test]
    fn round_trips_multi_frame_streams() {
        for len in [
            1,
            100,
            LZX_FRAME_SIZE,
            LZX_FRAME_SIZE + 1,
            3 * LZX_FRAME_SIZE + 777,
        ] {
            let data = sample(len);
            let packed = xmem_compress(&data, lzxc::WindowSize::KB128);
            let unpacked =
                decompress_xmem_lzx(&packed, data.len(), DEFAULT_LZX_WINDOW, 1 << 24).unwrap();
            assert_eq!(unpacked, data, "len {len}");
        }
    }

    #[test]
    fn enforces_output_cap() {
        let err = decompress_xmem_lzx(&[], 10_000, DEFAULT_LZX_WINDOW, 100).unwrap_err();
        assert!(matches!(err, FormatError::BoundsOverflow { .. }));
    }

    #[test]
    fn truncated_and_oversized_frames_are_rejected() {
        let data = sample(5_000);
        let packed = xmem_compress(&data, lzxc::WindowSize::KB128);
        let cut = &packed[..packed.len() / 2];
        assert!(matches!(
            decompress_xmem_lzx(cut, data.len(), DEFAULT_LZX_WINDOW, 1 << 20),
            Err(FormatError::Truncated { .. })
        ));
        // A frame that claims more output than the entry declares.
        assert!(matches!(
            decompress_xmem_lzx(&packed, 10, DEFAULT_LZX_WINDOW, 1 << 20),
            Err(FormatError::CorruptArchive { .. })
        ));
    }

    #[test]
    fn garbage_input_never_panics() {
        let mut seed = 0xDEAD_BEEFu32;
        for round in 0..500 {
            let len = 1 + (round % 300);
            let mut junk = Vec::with_capacity(len + 2);
            junk.extend_from_slice(&(len as u16).to_be_bytes());
            for _ in 0..len {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                junk.push((seed >> 24) as u8);
            }
            let _ = decompress_xmem_lzx(&junk, 4_096, DEFAULT_LZX_WINDOW, 1 << 20);
        }
    }
}
