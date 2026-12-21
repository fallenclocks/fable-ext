//! Detached Ed25519 signature verification for address library ID tables (`fablex-ids.json`).
//!
//! When an ID table release is signed by the FableExt release key, a detached sidecar file
//! (`<table_path>.sig`, e.g. `fablex-ids.json.sig`) ships beside it containing the 64-byte
//! Ed25519 signature over the exact raw bytes of `fablex-ids.json` (encoded as standard
//! base64, lowercase hex, or raw 64 bytes).
//!
//! Verification is pure-Rust RFC 8032 Ed25519 using `sha2::Sha512`, `#![forbid(unsafe_code)]`,
//! with zero OS or extra crate dependencies so it links cleanly into both `fablex_core.dll`
//! and the slim player `fablex` CLI.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha512};

/// Suffix appended to an ID table path to locate its detached Ed25519 signature sidecar.
pub const SIGNATURE_FILE_SUFFIX: &str = ".sig";

/// Optional environment variable holding comma-separated 64-hex Ed25519 public keys
/// trusted in addition to [`BUILTIN_TRUSTED_PUBLIC_KEYS`] (useful for testing and local
/// key-rotation drills).
pub const TRUSTED_PUBLIC_KEYS_ENV: &str = "FABLEX_ADDRLIB_PUBKEYS";

/// Built-in Ed25519 public keys trusted for official FableExt ID tables (64 lowercase hex
/// characters each).
///
/// Empty pre-launch until the offline release signing key is provisioned; once minted,
/// append the 64-hex public key here so players verify `fablex-ids.json.sig` offline.
/// Keeping previous keys in this slice during rotation ensures older signed tables remain
/// verifiable.
pub const BUILTIN_TRUSTED_PUBLIC_KEYS: &[&str] = &[];

/// Outcome of checking an ID table's detached Ed25519 signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureStatus {
    /// Detached signature exists and cryptographically verified against a trusted public key.
    Verified {
        /// First 16 lowercase hex characters of the matching Ed25519 public key.
        key_fingerprint: String,
    },
    /// No detached `.sig` sidecar exists beside the table.
    Unsigned,
    /// A syntactically valid `.sig` sidecar exists, but no trusted public keys are configured
    /// (for example in pre-launch builds before a release signing key is pinned).
    UnverifiedNoTrustedKeys,
    /// A detached `.sig` sidecar exists, but it is malformed or failed Ed25519 verification
    /// against every configured trusted key.
    Invalid(String),
}

impl SignatureStatus {
    /// Returns `true` when the signature was cryptographically verified.
    #[must_use]
    pub const fn is_verified(&self) -> bool {
        matches!(self, Self::Verified { .. })
    }

    /// Returns `true` when a signature sidecar was present and failed verification.
    #[must_use]
    pub const fn is_invalid(&self) -> bool {
        matches!(self, Self::Invalid(_))
    }

    /// Short machine-readable tag for JSON reports and logs.
    #[must_use]
    pub const fn tag(&self) -> &'static str {
        match self {
            Self::Verified { .. } => "verified",
            Self::Unsigned => "unsigned",
            Self::UnverifiedNoTrustedKeys => "unverified_no_trusted_keys",
            Self::Invalid(_) => "invalid",
        }
    }
}

/// Returns the detached signature sidecar path for `table_path` (`<table_path>.sig`).
#[must_use]
pub fn signature_path_for(table_path: &Path) -> PathBuf {
    let mut os = table_path.as_os_str().to_os_string();
    os.push(SIGNATURE_FILE_SUFFIX);
    PathBuf::from(os)
}

/// Formats the short 16-hex-character fingerprint of a 32-byte Ed25519 public key.
#[must_use]
pub fn key_fingerprint(pubkey: &[u8; 32]) -> String {
    let mut out = String::with_capacity(16);
    for b in &pubkey[..8] {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Parses a 32-byte Ed25519 public key encoded as 64 hex characters (optional `0x` prefix
/// and surrounding whitespace allowed).
pub fn parse_ed25519_pubkey_hex(input: &str) -> Result<[u8; 32], String> {
    let trimmed = input.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    let bytes = decode_hex(hex).ok_or_else(|| {
        format!(
            "Ed25519 public key must be 64 hexadecimal characters (got len {})",
            hex.len()
        )
    })?;
    bytes
        .try_into()
        .map_err(|v: Vec<u8>| format!("Ed25519 public key must be 32 bytes (got {})", v.len()))
}

/// Parses a detached 64-byte Ed25519 signature file.
///
/// Accepts:
/// - Raw 64-byte binary signature
/// - 128 hexadecimal characters (ASCII whitespace ignored)
/// - Standard or URL-safe Base64 encoding of 64 bytes (ASCII whitespace ignored)
pub fn parse_signature_file(raw: &[u8]) -> Result<[u8; 64], String> {
    if raw.len() == 64 {
        let mut out = [0u8; 64];
        out.copy_from_slice(raw);
        return Ok(out);
    }
    let text = std::str::from_utf8(raw).map_err(|_| {
        format!(
            "signature file ({} bytes) is neither raw 64-byte binary nor valid UTF-8",
            raw.len()
        )
    })?;
    let compact: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if compact.len() == 128 {
        if let Some(bytes) = decode_hex(&compact) {
            if let Ok(arr) = <[u8; 64]>::try_from(bytes) {
                return Ok(arr);
            }
        }
    }
    if let Some(bytes) = decode_base64(&compact) {
        let len = bytes.len();
        if let Ok(arr) = <[u8; 64]>::try_from(bytes) {
            return Ok(arr);
        }
        return Err(format!(
            "base64 signature decoded to {len} bytes (expected 64)"
        ));
    }
    Err(
        "signature file must contain raw 64 bytes, 128 hex characters, or base64-encoded 64 bytes"
            .to_owned(),
    )
}

/// Returns all configured trusted Ed25519 public keys from [`BUILTIN_TRUSTED_PUBLIC_KEYS`]
/// plus any valid comma-separated hex keys in [`TRUSTED_PUBLIC_KEYS_ENV`].
#[must_use]
pub fn configured_trusted_keys() -> Vec<[u8; 32]> {
    let mut keys = Vec::new();
    for &hex in BUILTIN_TRUSTED_PUBLIC_KEYS {
        if let Ok(k) = parse_ed25519_pubkey_hex(hex) {
            keys.push(k);
        }
    }
    if let Ok(env_val) = std::env::var(TRUSTED_PUBLIC_KEYS_ENV) {
        for part in env_val.split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            if let Ok(k) = parse_ed25519_pubkey_hex(part) {
                if !keys.contains(&k) {
                    keys.push(k);
                }
            }
        }
    }
    keys
}

/// Verifies the detached `.sig` sidecar beside `table_path` against `trusted_keys`.
#[must_use]
pub fn verify_table_signature(table_path: &Path, trusted_keys: &[[u8; 32]]) -> SignatureStatus {
    let sig_path = signature_path_for(table_path);
    verify_table_signature_with_path(table_path, &sig_path, trusted_keys)
}

/// Verifies `sig_path` as a detached Ed25519 signature over `table_path` against `trusted_keys`.
#[must_use]
pub fn verify_table_signature_with_path(
    table_path: &Path,
    sig_path: &Path,
    trusted_keys: &[[u8; 32]],
) -> SignatureStatus {
    if !sig_path.is_file() {
        return SignatureStatus::Unsigned;
    }
    let sig_raw = match std::fs::read(sig_path) {
        Ok(b) => b,
        Err(e) => {
            return SignatureStatus::Invalid(format!("failed to read {}: {e}", sig_path.display()))
        }
    };
    let sig = match parse_signature_file(&sig_raw) {
        Ok(s) => s,
        Err(e) => return SignatureStatus::Invalid(format!("{}: {e}", sig_path.display())),
    };
    if trusted_keys.is_empty() {
        return SignatureStatus::UnverifiedNoTrustedKeys;
    }
    let msg = match std::fs::read(table_path) {
        Ok(b) => b,
        Err(e) => {
            return SignatureStatus::Invalid(format!(
                "failed to read {}: {e}",
                table_path.display()
            ))
        }
    };
    for key in trusted_keys {
        if verify_ed25519(key, &msg, &sig).is_ok() {
            return SignatureStatus::Verified {
                key_fingerprint: key_fingerprint(key),
            };
        }
    }
    SignatureStatus::Invalid(format!(
        "Ed25519 signature in {} did not verify against any of the {} trusted key(s)",
        sig_path.display(),
        trusted_keys.len()
    ))
}

/// Strictly verifies a pure Ed25519 (RFC 8032 §5.1.7) signature over `message`.
///
/// Rejects non-canonical `S >= L`, non-canonical point encodings (`y >= p` or `x == 0` with
/// sign bit set), off-curve points, and any equation mismatch `[S]B != R + [k]A`.
pub fn verify_ed25519(
    public_key: &[u8; 32],
    message: &[u8],
    signature: &[u8; 64],
) -> Result<(), String> {
    let r_bytes: [u8; 32] = signature[..32].try_into().unwrap();
    let s_bytes: [u8; 32] = signature[32..64].try_into().unwrap();

    // RFC 8032 §5.1.7 step 1: check 0 <= S < L strictly to prevent signature malleability.
    let s = u256_from_le_bytes(&s_bytes);
    if !u256_lt(&s, &L_LIMBS) {
        return Err("non-canonical Ed25519 scalar S >= L".to_owned());
    }

    let a_point = ExtPoint::from_bytes(public_key)
        .ok_or_else(|| "invalid Ed25519 public key point encoding".to_owned())?;
    let r_point = ExtPoint::from_bytes(&r_bytes)
        .ok_or_else(|| "invalid Ed25519 signature R point encoding".to_owned())?;

    // RFC 8032 §5.1.7 step 2: k = SHA-512(dom2(0, "") || R || A || M) mod L (dom2 is empty).
    let mut hasher = Sha512::new();
    hasher.update(r_bytes);
    hasher.update(public_key);
    hasher.update(message);
    let digest = hasher.finalize();
    let mut h_bytes = [0u8; 64];
    h_bytes.copy_from_slice(&digest);
    let k = reduce_512_mod_l(&h_bytes);

    // Check [S]B == R + [k]A in projective extended coordinates.
    let lhs = ExtPoint::basepoint().scalar_mul(&s);
    let rhs = r_point.add(&a_point.scalar_mul(&k));
    if lhs.ct_eq(&rhs) {
        Ok(())
    } else {
        Err("Ed25519 signature verification failed".to_owned())
    }
}

// ---------------------------------------------------------------------------
// Minimal hex & base64 decoders (zero extra crates so slim player CLI stays tiny)
// ---------------------------------------------------------------------------

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for &[hi_ch, lo_ch] in bytes.as_chunks::<2>().0 {
        let hi = hex_nibble(hi_ch)?;
        let lo = hex_nibble(lo_ch)?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_base64(s: &str) -> Option<Vec<u8>> {
    if s.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity((bytes.len() * 3) / 4);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    let mut saw_pad = false;
    for &b in bytes {
        if b == b'=' {
            saw_pad = true;
            continue;
        }
        if saw_pad {
            return None;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    if bits > 0 && (buf & ((1u32 << bits) - 1)) != 0 {
        return None;
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// Finite field F_p (p = 2^255 - 19) in 5 radix-2^51 limbs
// ---------------------------------------------------------------------------

const MASK51: u64 = (1u64 << 51) - 1;

/// Field element modulo `p = 2^255 - 19`, stored as five 51-bit limbs.
#[derive(Debug, Clone, Copy)]
struct Fe([u64; 5]);

impl Fe {
    const ZERO: Self = Self([0, 0, 0, 0, 0]);
    const ONE: Self = Self([1, 0, 0, 0, 0]);

    /// Curve constant `d = -121665 / 121666 mod p`.
    const D: Self = Self([
        0x0003_4dca_1359_78a3,
        0x0001_a828_3b15_6ebd,
        0x0005_e7a2_6001_c029,
        0x0007_39c6_63a0_3cbb,
        0x0005_2036_cee2_b6ff,
    ]);

    /// `2 * d mod p`, used by the complete extended Edwards addition formula.
    fn d2() -> Self {
        Self::D.add(Self::D)
    }

    /// Square root of `-1` modulo `p`: `2^((p - 1) / 4) mod p`.
    const SQRT_M1: Self = Self([
        0x0006_1b27_4a0e_a0b0,
        0x0000_d5a5_fc8f_189d,
        0x0007_ef5e_9cbd_0c60,
        0x0007_8595_a680_4c9e,
        0x0002_b832_4804_fc1d,
    ]);

    /// Basepoint `B` x-coordinate.
    const BX: Self = Self([
        0x0006_2d60_8f25_d51a,
        0x0004_12a4_b4f6_592a,
        0x0007_5b71_71a4_b31d,
        0x0001_ff60_5271_18fe,
        0x0002_1693_6d3c_d6e5,
    ]);

    /// Basepoint `B` y-coordinate (`4 / 5 mod p`).
    const BY: Self = Self([
        0x0006_6666_6666_6658,
        0x0004_cccc_cccc_cccc,
        0x0001_9999_9999_9999,
        0x0003_3333_3333_3333,
        0x0006_6666_6666_6666,
    ]);

    /// Decodes a canonical 255-bit little-endian integer strictly `< p`.
    /// The top bit of byte 31 must already be masked off by the caller.
    fn from_canonical_bytes(bytes: &[u8; 32]) -> Option<Self> {
        let mut limbs = [0u64; 5];
        let w0 = u64::from_le_bytes(bytes[0..8].try_into().unwrap());
        let w1 = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        let w2 = u64::from_le_bytes(bytes[16..24].try_into().unwrap());
        let w3 = u64::from_le_bytes(bytes[24..32].try_into().unwrap());
        limbs[0] = w0 & MASK51;
        limbs[1] = ((w0 >> 51) | (w1 << 13)) & MASK51;
        limbs[2] = ((w1 >> 38) | (w2 << 26)) & MASK51;
        limbs[3] = ((w2 >> 25) | (w3 << 39)) & MASK51;
        limbs[4] = (w3 >> 12) & MASK51;

        // Reject values >= p = 2^255 - 19.
        let p_limbs = [MASK51 - 18, MASK51, MASK51, MASK51, MASK51];
        for i in (0..5).rev() {
            if limbs[i] < p_limbs[i] {
                return Some(Self(limbs));
            }
            if limbs[i] > p_limbs[i] {
                return None;
            }
        }
        // Equal to p -> non-canonical.
        None
    }

    fn reduce_limbs(mut l: [u64; 5]) -> Self {
        for _ in 0..2 {
            let c0 = l[0] >> 51;
            l[0] &= MASK51;
            l[1] += c0;
            let c1 = l[1] >> 51;
            l[1] &= MASK51;
            l[2] += c1;
            let c2 = l[2] >> 51;
            l[2] &= MASK51;
            l[3] += c2;
            let c3 = l[3] >> 51;
            l[3] &= MASK51;
            l[4] += c3;
            let c4 = l[4] >> 51;
            l[4] &= MASK51;
            l[0] += c4 * 19;
        }
        Self(l)
    }

    fn add(self, rhs: Self) -> Self {
        Self::reduce_limbs([
            self.0[0] + rhs.0[0],
            self.0[1] + rhs.0[1],
            self.0[2] + rhs.0[2],
            self.0[3] + rhs.0[3],
            self.0[4] + rhs.0[4],
        ])
    }

    fn sub(self, rhs: Self) -> Self {
        // Add 2*p to avoid underflow before reducing.
        const P2_0: u64 = 2 * (MASK51 - 18);
        const P2_REST: u64 = 2 * MASK51;
        Self::reduce_limbs([
            self.0[0] + P2_0 - rhs.0[0],
            self.0[1] + P2_REST - rhs.0[1],
            self.0[2] + P2_REST - rhs.0[2],
            self.0[3] + P2_REST - rhs.0[3],
            self.0[4] + P2_REST - rhs.0[4],
        ])
    }

    fn neg(self) -> Self {
        Self::ZERO.sub(self)
    }

    fn mul(self, rhs: Self) -> Self {
        let a = [
            u128::from(self.0[0]),
            u128::from(self.0[1]),
            u128::from(self.0[2]),
            u128::from(self.0[3]),
            u128::from(self.0[4]),
        ];
        let b = [
            u128::from(rhs.0[0]),
            u128::from(rhs.0[1]),
            u128::from(rhs.0[2]),
            u128::from(rhs.0[3]),
            u128::from(rhs.0[4]),
        ];
        let b19 = [b[0], b[1] * 19, b[2] * 19, b[3] * 19, b[4] * 19];

        let mut t = [0u128; 5];
        t[0] = a[0] * b[0] + a[1] * b19[4] + a[2] * b19[3] + a[3] * b19[2] + a[4] * b19[1];
        t[1] = a[0] * b[1] + a[1] * b[0] + a[2] * b19[4] + a[3] * b19[3] + a[4] * b19[2];
        t[2] = a[0] * b[2] + a[1] * b[1] + a[2] * b[0] + a[3] * b19[4] + a[4] * b19[3];
        t[3] = a[0] * b[3] + a[1] * b[2] + a[2] * b[1] + a[3] * b[0] + a[4] * b19[4];
        t[4] = a[0] * b[4] + a[1] * b[3] + a[2] * b[2] + a[3] * b[1] + a[4] * b[0];

        let mask = u128::from(MASK51);
        let c0 = t[0] >> 51;
        t[0] &= mask;
        t[1] += c0;
        let c1 = t[1] >> 51;
        t[1] &= mask;
        t[2] += c1;
        let c2 = t[2] >> 51;
        t[2] &= mask;
        t[3] += c2;
        let c3 = t[3] >> 51;
        t[3] &= mask;
        t[4] += c3;
        let c4 = t[4] >> 51;
        t[4] &= mask;
        t[0] += c4 * 19;
        let c0b = t[0] >> 51;
        t[0] &= mask;
        t[1] += c0b;

        Self([
            t[0] as u64,
            t[1] as u64,
            t[2] as u64,
            t[3] as u64,
            t[4] as u64,
        ])
    }

    fn sq(self) -> Self {
        self.mul(self)
    }

    fn pow_u256(self, exp: &[u64; 4]) -> Self {
        let mut acc = Self::ONE;
        let mut base = self;
        for &word in exp {
            for bit in 0..64 {
                if ((word >> bit) & 1) == 1 {
                    acc = acc.mul(base);
                }
                base = base.sq();
            }
        }
        acc
    }

    /// Computes `self^(p - 2) mod p` (multiplicative inverse for non-zero elements).
    #[cfg(test)]
    fn invert(self) -> Self {
        const P_MINUS_2: [u64; 4] = [
            0xffff_ffff_ffff_ffeb,
            0xffff_ffff_ffff_ffff,
            0xffff_ffff_ffff_ffff,
            0x7fff_ffff_ffff_ffff,
        ];
        self.pow_u256(&P_MINUS_2)
    }

    /// Computes `self^((p - 5) / 8) mod p` for RFC 8032 §5.1.3 square-root recovery.
    fn pow_p_minus_5_div_8(self) -> Self {
        const EXP: [u64; 4] = [
            0xffff_ffff_ffff_fffd,
            0xffff_ffff_ffff_ffff,
            0xffff_ffff_ffff_ffff,
            0x0fff_ffff_ffff_ffff,
        ];
        self.pow_u256(&EXP)
    }

    fn to_bytes(self) -> [u8; 32] {
        let mut l = Self::reduce_limbs(self.0).0;
        // Conditionally subtract p if l >= p.
        let mut q = (l[0] + 19) >> 51;
        q = (l[1] + q) >> 51;
        q = (l[2] + q) >> 51;
        q = (l[3] + q) >> 51;
        q = (l[4] + q) >> 51;

        l[0] += 19 * q;
        let c0 = l[0] >> 51;
        l[0] &= MASK51;
        l[1] += c0;
        let c1 = l[1] >> 51;
        l[1] &= MASK51;
        l[2] += c1;
        let c2 = l[2] >> 51;
        l[2] &= MASK51;
        l[3] += c2;
        let c3 = l[3] >> 51;
        l[3] &= MASK51;
        l[4] += c3;
        l[4] &= MASK51;

        let w0 = l[0] | (l[1] << 51);
        let w1 = (l[1] >> 13) | (l[2] << 38);
        let w2 = (l[2] >> 26) | (l[3] << 25);
        let w3 = (l[3] >> 39) | (l[4] << 12);

        let mut out = [0u8; 32];
        out[0..8].copy_from_slice(&w0.to_le_bytes());
        out[8..16].copy_from_slice(&w1.to_le_bytes());
        out[16..24].copy_from_slice(&w2.to_le_bytes());
        out[24..32].copy_from_slice(&w3.to_le_bytes());
        out
    }

    fn is_zero(self) -> bool {
        self.to_bytes() == [0u8; 32]
    }

    fn is_odd(self) -> bool {
        (self.to_bytes()[0] & 1) == 1
    }

    fn eq_field(self, rhs: Self) -> bool {
        self.sub(rhs).is_zero()
    }
}

// ---------------------------------------------------------------------------
// Extended twisted Edwards curve point (X : Y : Z : T), x = X/Z, y = Y/Z, xy = T/Z
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct ExtPoint {
    x: Fe,
    y: Fe,
    z: Fe,
    t: Fe,
}

impl ExtPoint {
    const IDENTITY: Self = Self {
        x: Fe::ZERO,
        y: Fe::ONE,
        z: Fe::ONE,
        t: Fe::ZERO,
    };

    fn basepoint() -> Self {
        Self {
            x: Fe::BX,
            y: Fe::BY,
            z: Fe::ONE,
            t: Fe::BX.mul(Fe::BY),
        }
    }

    /// Strict RFC 8032 §5.1.3 point decompression.
    fn from_bytes(bytes: &[u8; 32]) -> Option<Self> {
        let sign = (bytes[31] >> 7) == 1;
        let mut y_bytes = *bytes;
        y_bytes[31] &= 0x7F;
        let y = Fe::from_canonical_bytes(&y_bytes)?;

        // u = y^2 - 1, v = d * y^2 + 1
        let y2 = y.sq();
        let u = y2.sub(Fe::ONE);
        let v = Fe::D.mul(y2).add(Fe::ONE);

        // Candidate x = u * v^3 * (u * v^7)^((p - 5) / 8)
        let v2 = v.sq();
        let v3 = v2.mul(v);
        let v7 = v3.sq().mul(v);
        let uv7 = u.mul(v7);
        let mut x = u.mul(v3).mul(uv7.pow_p_minus_5_div_8());

        // Check v * x^2 == u or v * x^2 == -u
        let vx2 = v.mul(x.sq());
        if !vx2.eq_field(u) {
            if vx2.eq_field(u.neg()) {
                x = x.mul(Fe::SQRT_M1);
            } else {
                return None;
            }
        }
        // RFC 8032 §5.1.3: if x == 0 and sign bit is 1, decoding MUST fail.
        if x.is_zero() {
            if sign {
                return None;
            }
        } else if x.is_odd() != sign {
            x = x.neg();
        }

        Some(Self {
            x,
            y,
            z: Fe::ONE,
            t: x.mul(y),
        })
    }

    /// Unified complete extended twisted Edwards addition (valid for all points, including
    /// identity and point doubling).
    fn add(&self, rhs: &Self) -> Self {
        let a = self.y.sub(self.x).mul(rhs.y.sub(rhs.x));
        let b = self.y.add(self.x).mul(rhs.y.add(rhs.x));
        let c = self.t.mul(rhs.t).mul(Fe::d2());
        let d = self.z.mul(rhs.z);
        let d = d.add(d);
        let e = b.sub(a);
        let f = d.sub(c);
        let g = d.add(c);
        let h = b.add(a);
        Self {
            x: e.mul(f),
            y: g.mul(h),
            z: f.mul(g),
            t: e.mul(h),
        }
    }

    fn scalar_mul(&self, scalar: &[u64; 4]) -> Self {
        let mut acc = Self::IDENTITY;
        let mut base = *self;
        for &word in scalar {
            for bit in 0..64 {
                if ((word >> bit) & 1) == 1 {
                    acc = acc.add(&base);
                }
                base = base.add(&base);
            }
        }
        acc
    }

    /// Projective equality: `(X1/Z1, Y1/Z1) == (X2/Z2, Y2/Z2)`.
    fn ct_eq(&self, rhs: &Self) -> bool {
        self.x.mul(rhs.z).eq_field(rhs.x.mul(self.z))
            && self.y.mul(rhs.z).eq_field(rhs.y.mul(self.z))
    }

    #[cfg(test)]
    fn to_bytes(self) -> [u8; 32] {
        let z_inv = self.z.invert();
        let x = self.x.mul(z_inv);
        let y = self.y.mul(z_inv);
        let mut out = y.to_bytes();
        if x.is_odd() {
            out[31] |= 0x80;
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Scalar group order L = 2^252 + 27742317777372353535851937790883648493
// ---------------------------------------------------------------------------

const L_LIMBS: [u64; 4] = [
    0x5812_631a_5cf5_d3ed,
    0x14de_f9de_a2f7_9cd6,
    0x0000_0000_0000_0000,
    0x1000_0000_0000_0000,
];

fn u256_from_le_bytes(bytes: &[u8; 32]) -> [u64; 4] {
    [
        u64::from_le_bytes(bytes[0..8].try_into().unwrap()),
        u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
        u64::from_le_bytes(bytes[16..24].try_into().unwrap()),
        u64::from_le_bytes(bytes[24..32].try_into().unwrap()),
    ]
}

fn u256_lt(a: &[u64; 4], b: &[u64; 4]) -> bool {
    for i in (0..4).rev() {
        if a[i] != b[i] {
            return a[i] < b[i];
        }
    }
    false
}

/// Reduces a 512-bit little-endian integer modulo `L` via exact shift-and-subtract.
fn reduce_512_mod_l(bytes: &[u8; 64]) -> [u64; 4] {
    // `rem` holds a 256-bit value strictly < L; shifting left by 1 keeps it < 2*L < 2^254.
    let mut rem = [0u64; 4];
    for byte_idx in (0..64).rev() {
        let byte = bytes[byte_idx];
        for bit_idx in (0..8).rev() {
            let bit = u64::from((byte >> bit_idx) & 1);
            // rem = (rem << 1) | bit
            let c0 = rem[0] >> 63;
            let c1 = rem[1] >> 63;
            let c2 = rem[2] >> 63;
            rem[0] = (rem[0] << 1) | bit;
            rem[1] = (rem[1] << 1) | c0;
            rem[2] = (rem[2] << 1) | c1;
            rem[3] = (rem[3] << 1) | c2;
            if !u256_lt(&rem, &L_LIMBS) {
                let mut borrow = 0u64;
                for i in 0..4 {
                    let (d1, b1) = rem[i].overflowing_sub(L_LIMBS[i]);
                    let (d2, b2) = d1.overflowing_sub(borrow);
                    rem[i] = d2;
                    borrow = u64::from(b1 || b2);
                }
            }
        }
    }
    rem
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_to_bytes(s: &str) -> Vec<u8> {
        decode_hex(s).expect("valid test hex")
    }

    /// Official RFC 8032 §7.1 Ed25519 Test Vectors 1, 2, and 3.
    #[test]
    fn rfc8032_section_7_1_vectors_verify() {
        let vectors = [
            // TEST 1 (empty message)
            (
                "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
                "",
                "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155\
                 5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
            ),
            // TEST 2 (1-byte message 0x72)
            (
                "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
                "72",
                "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da\
                 085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
            ),
            // TEST 3 (2-byte message 0xaf82)
            (
                "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025",
                "af82",
                "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac\
                 18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
            ),
        ];

        for (idx, (pk_hex, msg_hex, sig_hex)) in vectors.iter().enumerate() {
            let pk = parse_ed25519_pubkey_hex(pk_hex).unwrap();
            let msg = hex_to_bytes(msg_hex);
            let sig: [u8; 64] = hex_to_bytes(sig_hex).try_into().unwrap();

            assert!(
                verify_ed25519(&pk, &msg, &sig).is_ok(),
                "RFC 8032 vector {} should verify",
                idx + 1
            );

            // Tamper message
            let mut bad_msg = msg.clone();
            bad_msg.push(0x00);
            assert!(verify_ed25519(&pk, &bad_msg, &sig).is_err());

            // Tamper signature bit
            let mut bad_sig = sig;
            bad_sig[0] ^= 0x01;
            assert!(verify_ed25519(&pk, &msg, &bad_sig).is_err());

            // Tamper public key
            let mut bad_pk = pk;
            bad_pk[0] ^= 0x01;
            assert!(verify_ed25519(&bad_pk, &msg, &sig).is_err());
        }
    }

    #[test]
    fn rejects_non_canonical_scalar_s_ge_l() {
        let pk = parse_ed25519_pubkey_hex(
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
        )
        .unwrap();
        let mut sig: [u8; 64] = hex_to_bytes(
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155\
             5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
        )
        .try_into()
        .unwrap();

        // Add L to S (classic Ed25519 malleability attack: S' = S + L).
        let s = u256_from_le_bytes(&sig[32..64].try_into().unwrap());
        let mut s_plus_l = [0u64; 4];
        let mut carry = 0u64;
        for i in 0..4 {
            let (a, c1) = s[i].overflowing_add(L_LIMBS[i]);
            let (b, c2) = a.overflowing_add(carry);
            s_plus_l[i] = b;
            carry = u64::from(c1 || c2);
        }
        for i in 0..4 {
            sig[32 + i * 8..32 + (i + 1) * 8].copy_from_slice(&s_plus_l[i].to_le_bytes());
        }
        let err = verify_ed25519(&pk, b"", &sig).unwrap_err();
        assert!(err.contains("S >= L"), "{err}");
    }

    #[test]
    fn rejects_non_canonical_y_ge_p_and_signed_zero_x() {
        // y = p = 2^255 - 19 -> must fail decoding.
        let mut p_bytes = [0xFFu8; 32];
        p_bytes[0] = 0xED;
        p_bytes[31] = 0x7F;
        assert!(ExtPoint::from_bytes(&p_bytes).is_none());

        // y = 1 gives x = 0; sign bit 1 must be rejected per RFC 8032 §5.1.3.
        let mut zero_x_neg = [0u8; 32];
        zero_x_neg[0] = 1;
        zero_x_neg[31] = 0x80;
        assert!(ExtPoint::from_bytes(&zero_x_neg).is_none());

        // Basepoint round-trips through encode/decode.
        let b = ExtPoint::basepoint();
        let encoded = b.to_bytes();
        let decoded = ExtPoint::from_bytes(&encoded).unwrap();
        assert!(b.ct_eq(&decoded));
    }

    #[test]
    fn parses_hex_base64_and_raw_signature_files() {
        let sig_hex = "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155\
                       5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b";
        let raw: [u8; 64] = hex_to_bytes(sig_hex).try_into().unwrap();
        assert_eq!(parse_signature_file(&raw).unwrap(), raw);
        assert_eq!(
            parse_signature_file(format!("  {sig_hex}\n").as_bytes()).unwrap(),
            raw
        );
        let b64 = encode_test_base64(&raw);
        assert_eq!(parse_signature_file(b64.as_bytes()).unwrap(), raw);
        assert_eq!(
            parse_signature_file(format!("{b64}\r\n").as_bytes()).unwrap(),
            raw
        );
        assert!(parse_signature_file(b"not-a-valid-signature!!!").is_err());
    }

    fn encode_test_base64(input: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in input.chunks(3) {
            let b0 = chunk[0];
            let b1 = *chunk.get(1).unwrap_or(&0);
            let b2 = *chunk.get(2).unwrap_or(&0);
            out.push(TABLE[(b0 >> 2) as usize] as char);
            out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
            if chunk.len() > 1 {
                out.push(TABLE[(((b1 & 0x0F) << 2) | (b2 >> 6)) as usize] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(TABLE[(b2 & 0x3F) as usize] as char);
            } else {
                out.push('=');
            }
        }
        out
    }

    #[test]
    fn verify_table_signature_file_states() {
        let dir = tempfile::tempdir().unwrap();
        let table = dir.path().join("fablex-ids.json");
        std::fs::write(&table, b"\x72").unwrap(); // RFC 8032 vector 2 message

        let pk = parse_ed25519_pubkey_hex(
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
        )
        .unwrap();
        let sig_hex = "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da\
                       085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00";

        // Unsigned when .sig is absent
        assert_eq!(
            verify_table_signature(&table, &[pk]),
            SignatureStatus::Unsigned
        );

        // Present .sig with no trusted keys -> UnverifiedNoTrustedKeys
        let sig_path = signature_path_for(&table);
        std::fs::write(&sig_path, format!("{sig_hex}\n")).unwrap();
        assert_eq!(
            verify_table_signature(&table, &[]),
            SignatureStatus::UnverifiedNoTrustedKeys
        );

        // Present .sig with matching trusted key -> Verified
        assert_eq!(
            verify_table_signature(&table, &[pk]),
            SignatureStatus::Verified {
                key_fingerprint: "3d4017c3e843895a".to_owned()
            }
        );

        // Tamper table bytes -> Invalid
        std::fs::write(&table, b"\x73").unwrap();
        assert!(verify_table_signature(&table, &[pk]).is_invalid());
    }
}
