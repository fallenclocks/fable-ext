//! Core `#[repr(C)]` primitive slices, vectors, opaque handles, and status enums.

use core::fmt;

use crate::constants::{
    FABLEX_DOMAIN_CHARACTER, FABLEX_DOMAIN_COMBAT, FABLEX_DOMAIN_ECONOMY, FABLEX_DOMAIN_NPC_SOCIAL,
    FABLEX_DOMAIN_UI, FABLEX_DOMAIN_WORLD,
};

/// Non-owning UTF-8 string slice passed across the FableExt C ABI.
///
/// The referenced bytes are NOT required to be NUL-terminated. When `len == 0`,
/// `ptr` may be `NULL`.
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct FablexStr {
    /// Pointer to UTF-8 encoded bytes (may be `NULL` only when `len == 0`).
    pub ptr: *const u8,
    /// Length of the UTF-8 byte sequence in bytes.
    pub len: usize,
}

impl FablexStr {
    /// Creates an empty `FablexStr` (`ptr = NULL`, `len = 0`).
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            ptr: core::ptr::null(),
            len: 0,
        }
    }

    /// Creates a `FablexStr` borrowing an existing Rust `&str`.
    ///
    /// Returns [`Self::empty`] (`ptr = NULL, len = 0`) when `s` is empty.
    /// The caller must ensure the resulting `FablexStr` is not used after `s`
    /// ceases to be valid.
    #[must_use]
    pub const fn from_str(s: &str) -> Self {
        if s.is_empty() {
            Self::empty()
        } else {
            Self {
                ptr: s.as_ptr(),
                len: s.len(),
            }
        }
    }

    /// Returns `true` if `len == 0`.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Borrows the underlying byte slice after validating null and length invariants.
    ///
    /// Returns `Ok(&[])` when `self.len == 0` (even if `self.ptr` is `NULL`).
    /// Returns `Err(FablexStatus::ErrInvalidArg)` if `self.len > 0` and either
    /// `self.ptr` is `NULL` or `self.len > isize::MAX as usize`.
    ///
    /// # Safety
    ///
    /// When `self.len > 0` and `self.ptr` is non-null, `self.ptr` must point to
    /// `self.len` readable, initialized bytes valid for the lifetime of the
    /// returned reference, and the memory must not be mutated for that lifetime.
    #[allow(unsafe_code)]
    pub unsafe fn as_bytes(&self) -> Result<&[u8], FablexStatus> {
        if self.len == 0 {
            return Ok(&[]);
        }
        if self.ptr.is_null() || self.len > isize::MAX as usize {
            return Err(FablexStatus::ErrInvalidArg);
        }
        // SAFETY: Caller guarantees `self.ptr` is valid for reads of `self.len`
        // initialized bytes for the returned lifetime; we verified `self.ptr` is
        // non-null and `self.len <= isize::MAX` (and `u8` has alignment 1).
        Ok(unsafe { core::slice::from_raw_parts(self.ptr, self.len) })
    }

    /// Borrows the underlying bytes as a validated UTF-8 `&str`.
    ///
    /// Returns `Err(FablexStatus::ErrInvalidArg)` if the pointer/length invariants
    /// fail or if the bytes are not valid UTF-8.
    ///
    /// # Safety
    ///
    /// Caller must uphold the exact preconditions of [`Self::as_bytes`].
    #[allow(unsafe_code)]
    pub unsafe fn as_str(&self) -> Result<&str, FablexStatus> {
        // SAFETY: Caller upholds the preconditions of `Self::as_bytes`.
        let bytes = unsafe { self.as_bytes()? };
        core::str::from_utf8(bytes).map_err(|_| FablexStatus::ErrInvalidArg)
    }
}

impl Default for FablexStr {
    fn default() -> Self {
        Self::empty()
    }
}

/// Non-owning binary byte buffer slice passed across the FableExt C ABI.
///
/// When `len == 0`, `ptr` may be `NULL`.
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct FablexBytes {
    /// Pointer to raw bytes (may be `NULL` only when `len == 0`).
    pub ptr: *const u8,
    /// Length of the byte buffer in bytes.
    pub len: usize,
}

impl FablexBytes {
    /// Creates an empty `FablexBytes` (`ptr = NULL`, `len = 0`).
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            ptr: core::ptr::null(),
            len: 0,
        }
    }

    /// Creates a `FablexBytes` borrowing an existing Rust byte slice.
    ///
    /// Returns [`Self::empty`] (`ptr = NULL, len = 0`) when `bytes` is empty.
    /// The caller must ensure the resulting `FablexBytes` is not used after
    /// `bytes` ceases to be valid.
    #[must_use]
    pub const fn from_slice(bytes: &[u8]) -> Self {
        if bytes.is_empty() {
            Self::empty()
        } else {
            Self {
                ptr: bytes.as_ptr(),
                len: bytes.len(),
            }
        }
    }

    /// Returns `true` if `len == 0`.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Borrows the underlying byte slice after validating null and length invariants.
    ///
    /// Returns `Ok(&[])` when `self.len == 0` (even if `self.ptr` is `NULL`).
    /// Returns `Err(FablexStatus::ErrInvalidArg)` if `self.len > 0` and either
    /// `self.ptr` is `NULL` or `self.len > isize::MAX as usize`.
    ///
    /// # Safety
    ///
    /// When `self.len > 0` and `self.ptr` is non-null, `self.ptr` must point to
    /// `self.len` readable, initialized bytes valid for the lifetime of the
    /// returned reference, and the memory must not be mutated for that lifetime.
    #[allow(unsafe_code)]
    pub unsafe fn as_slice(&self) -> Result<&[u8], FablexStatus> {
        if self.len == 0 {
            return Ok(&[]);
        }
        if self.ptr.is_null() || self.len > isize::MAX as usize {
            return Err(FablexStatus::ErrInvalidArg);
        }
        // SAFETY: Caller guarantees `self.ptr` is valid for reads of `self.len`
        // initialized bytes for the returned lifetime; we verified `self.ptr` is
        // non-null and `self.len <= isize::MAX` (and `u8` has alignment 1).
        Ok(unsafe { core::slice::from_raw_parts(self.ptr, self.len) })
    }
}

impl Default for FablexBytes {
    fn default() -> Self {
        Self::empty()
    }
}

/// 3D single-precision floating-point vector passed across the C ABI.
#[repr(C)]
#[derive(Debug, Default, Copy, Clone, PartialEq)]
pub struct FablexVec3 {
    /// X coordinate.
    pub x: f32,
    /// Y coordinate.
    pub y: f32,
    /// Z coordinate.
    pub z: f32,
}

impl FablexVec3 {
    /// Constructs a new `FablexVec3` from `(x, y, z)` components.
    #[must_use]
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    /// Converts this vector into a `[f32; 3]` array.
    #[must_use]
    pub const fn to_array(self) -> [f32; 3] {
        [self.x, self.y, self.z]
    }

    /// Creates a `FablexVec3` from a `[f32; 3]` array.
    #[must_use]
    pub const fn from_array(arr: [f32; 3]) -> Self {
        Self {
            x: arr[0],
            y: arr[1],
            z: arr[2],
        }
    }
}

/// Opaque handle identifying a loaded FableExt mod.
///
/// The sentinel value `0` (`FablexModHandle::INVALID`) represents an invalid handle.
#[repr(transparent)]
#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FablexModHandle(pub u64);

impl FablexModHandle {
    /// Sentinel value representing an invalid or unset mod handle.
    pub const INVALID: Self = Self(0);

    /// Returns `true` when this handle is non-zero.
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.0 != 0
    }

    /// Returns the underlying raw `u64` identifier.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Opaque handle identifying a mounted virtual filesystem or audio override.
///
/// The sentinel value `0` (`FablexOverrideHandle::INVALID`) represents an invalid handle.
#[repr(transparent)]
#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FablexOverrideHandle(pub u64);

impl FablexOverrideHandle {
    /// Sentinel value representing an invalid or unset override handle.
    pub const INVALID: Self = Self(0);

    /// Returns `true` when this handle is non-zero.
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.0 != 0
    }

    /// Returns the underlying raw `u64` identifier.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Opaque handle identifying a registered hook or event subscription callback.
///
/// The sentinel value `0` (`FablexCallbackHandle::INVALID`) represents an invalid handle.
#[repr(transparent)]
#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FablexCallbackHandle(pub u64);

impl FablexCallbackHandle {
    /// Sentinel value representing an invalid or unset callback handle.
    pub const INVALID: Self = Self(0);

    /// Returns `true` when this handle is non-zero.
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.0 != 0
    }

    /// Returns the underlying raw `u64` identifier.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Opaque handle identifying a runtime game entity (hero, NPC, vendor, enemy).
///
/// The sentinel value `0` (`FablexEntityHandle::INVALID`) represents an invalid
/// or unspecified entity handle.
#[repr(transparent)]
#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FablexEntityHandle(pub u64);

impl FablexEntityHandle {
    /// Sentinel value representing an invalid or unspecified entity handle.
    pub const INVALID: Self = Self(0);

    /// Returns `true` when this handle is non-zero.
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.0 != 0
    }

    /// Returns the underlying raw `u64` identifier.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Opaque handle identifying a registered DX12 overlay UI panel.
///
/// The sentinel value `0` (`FablexUiPanelHandle::INVALID`) represents an invalid handle.
#[repr(transparent)]
#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FablexUiPanelHandle(pub u64);

impl FablexUiPanelHandle {
    /// Sentinel value representing an invalid or unset UI panel handle.
    pub const INVALID: Self = Self(0);

    /// Returns `true` when this handle is non-zero.
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.0 != 0
    }

    /// Returns the underlying raw `u64` identifier.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Status code returned by FableExt C ABI host and plugin functions.
#[repr(i32)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum FablexStatus {
    /// Operation succeeded.
    Ok = 0,
    /// Caller supplied a null pointer, invalid UTF-8, invalid ID, or out-of-range argument.
    ErrInvalidArg = -1,
    /// Requested key, entity, signature, or handle was not found.
    ErrNotFound = -2,
    /// Host and plugin C ABI versions are incompatible.
    ErrAbiMismatch = -3,
    /// Requested RPG domain or subsystem is unavailable or degraded on this build.
    ErrDomainUnavailable = -4,
    /// Caller lacks permission to access the requested namespace or resource.
    ErrPermissionDenied = -5,
    /// Mod exceeded its memory, instruction, or entry quota.
    ErrQuotaExceeded = -6,
    /// Operation conflicted with an existing registration, exclusive path, or active lock.
    ErrConflict = -7,
    /// Caller output buffer was too small; `out_len` holds the required byte count.
    ErrBufferTooSmall = -8,
    /// Underlying filesystem or I/O operation failed.
    ErrIo = -9,
    /// Internal runtime error or trapped panic across the FFI boundary.
    ErrInternal = -100,
}

impl FablexStatus {
    /// Returns `true` if the status is [`FablexStatus::Ok`].
    #[must_use]
    pub const fn is_ok(self) -> bool {
        matches!(self, Self::Ok)
    }

    /// Returns `true` if the status represents an error.
    #[must_use]
    pub const fn is_err(self) -> bool {
        !self.is_ok()
    }

    /// Returns the signed 32-bit integer discriminant for this status.
    #[must_use]
    pub const fn as_i32(self) -> i32 {
        self as i32
    }

    /// Converts a raw `i32` status code into a [`FablexStatus`], if recognized.
    #[must_use]
    pub const fn from_i32(code: i32) -> Option<Self> {
        match code {
            0 => Some(Self::Ok),
            -1 => Some(Self::ErrInvalidArg),
            -2 => Some(Self::ErrNotFound),
            -3 => Some(Self::ErrAbiMismatch),
            -4 => Some(Self::ErrDomainUnavailable),
            -5 => Some(Self::ErrPermissionDenied),
            -6 => Some(Self::ErrQuotaExceeded),
            -7 => Some(Self::ErrConflict),
            -8 => Some(Self::ErrBufferTooSmall),
            -9 => Some(Self::ErrIo),
            -100 => Some(Self::ErrInternal),
            _ => None,
        }
    }
}

impl fmt::Display for FablexStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Ok => "Ok",
            Self::ErrInvalidArg => "ErrInvalidArg",
            Self::ErrNotFound => "ErrNotFound",
            Self::ErrAbiMismatch => "ErrAbiMismatch",
            Self::ErrDomainUnavailable => "ErrDomainUnavailable",
            Self::ErrPermissionDenied => "ErrPermissionDenied",
            Self::ErrQuotaExceeded => "ErrQuotaExceeded",
            Self::ErrConflict => "ErrConflict",
            Self::ErrBufferTooSmall => "ErrBufferTooSmall",
            Self::ErrIo => "ErrIo",
            Self::ErrInternal => "ErrInternal",
        };
        write!(f, "{label} ({})", self.as_i32())
    }
}

/// Structured log severity level accepted by [`crate::FablexHostApi::log`].
#[repr(u32)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FablexLogLevel {
    /// Fine-grained diagnostic trace output.
    Trace = 0,
    /// Developer debugging details.
    Debug = 1,
    /// Standard informational milestone.
    Info = 2,
    /// Recoverable anomaly or degraded feature notice.
    Warn = 3,
    /// Operation failure or critical error.
    Error = 4,
}

impl FablexLogLevel {
    /// Returns the unsigned 32-bit integer discriminant for this log level.
    #[must_use]
    pub const fn as_u32(self) -> u32 {
        self as u32
    }

    /// Converts a raw `u32` value into a [`FablexLogLevel`], if recognized.
    #[must_use]
    pub const fn from_u32(val: u32) -> Option<Self> {
        match val {
            0 => Some(Self::Trace),
            1 => Some(Self::Debug),
            2 => Some(Self::Info),
            3 => Some(Self::Warn),
            4 => Some(Self::Error),
            _ => None,
        }
    }
}

impl fmt::Display for FablexLogLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Trace => "TRACE",
            Self::Debug => "DEBUG",
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        };
        f.write_str(label)
    }
}

/// Identifier of an optional `0.x-experimental` RPG domain queried via
/// [`crate::FablexHostApi::query_domain`].
#[repr(u32)]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum FablexDomainId {
    /// Character meshes, morph weights, and wardrobe items (`"character"`).
    Character = 1,
    /// DX12 ImGui overlay, menu events, and input capture (`"ui"`).
    Ui = 2,
    /// Shops, pricing, property rent, and job rewards (`"economy"`).
    Economy = 3,
    /// Villager memory flags, routines, reputation, and relationships (`"npc_social"`).
    NpcSocial = 4,
    /// Damage, Will spell upgrades, finishers, weapon stats, and encounters (`"combat"`).
    Combat = 5,
    /// Quests, Demon Doors, region streaming, time, weather, and audio (`"world"`).
    World = 6,
}

impl FablexDomainId {
    /// Returns the unsigned 32-bit integer discriminant for this domain.
    #[must_use]
    pub const fn as_u32(self) -> u32 {
        self as u32
    }

    /// Converts a raw `u32` domain identifier into a [`FablexDomainId`], if recognized.
    #[must_use]
    pub const fn from_u32(val: u32) -> Option<Self> {
        match val {
            FABLEX_DOMAIN_CHARACTER => Some(Self::Character),
            FABLEX_DOMAIN_UI => Some(Self::Ui),
            FABLEX_DOMAIN_ECONOMY => Some(Self::Economy),
            FABLEX_DOMAIN_NPC_SOCIAL => Some(Self::NpcSocial),
            FABLEX_DOMAIN_COMBAT => Some(Self::Combat),
            FABLEX_DOMAIN_WORLD => Some(Self::World),
            _ => None,
        }
    }

    /// Returns the canonical lowercase manifest key for this domain.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Character => "character",
            Self::Ui => "ui",
            Self::Economy => "economy",
            Self::NpcSocial => "npc_social",
            Self::Combat => "combat",
            Self::World => "world",
        }
    }
}

impl fmt::Display for FablexDomainId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

const _: () = {
    assert!(FablexDomainId::Character as u32 == FABLEX_DOMAIN_CHARACTER);
    assert!(FablexDomainId::Ui as u32 == FABLEX_DOMAIN_UI);
    assert!(FablexDomainId::Economy as u32 == FABLEX_DOMAIN_ECONOMY);
    assert!(FablexDomainId::NpcSocial as u32 == FABLEX_DOMAIN_NPC_SOCIAL);
    assert!(FablexDomainId::Combat as u32 == FABLEX_DOMAIN_COMBAT);
    assert!(FablexDomainId::World as u32 == FABLEX_DOMAIN_WORLD);
};
