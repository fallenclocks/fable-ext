//! Unified error enum for safe `fablex-sdk` FFI wrappers, config, keybinds, and co-save APIs.

use fablex_abi::FablexStatus;

use crate::config::ConfigError;
use crate::cosave::CoSaveError;
use crate::keybind::KeybindError;

/// Unified error type returned by safe [`crate::HostApi`], domain wrappers, and
/// [`crate::FablexPlugin`] lifecycle callbacks.
#[derive(Debug, thiserror::Error)]
pub enum SdkError {
    /// A required C ABI pointer was `NULL`.
    #[error("{context}: received null pointer")]
    NullPointer {
        /// API context where the null pointer was observed.
        context: &'static str,
    },

    /// A C ABI pointer did not meet the required alignment of its target struct.
    #[error("{context}: misaligned pointer 0x{addr:x} (required alignment {required_align})")]
    MisalignedPointer {
        /// API context where the misaligned pointer was observed.
        context: &'static str,
        /// Raw integer address of the pointer.
        addr: usize,
        /// Minimum alignment required by `T`.
        required_align: usize,
    },

    /// A C ABI vtable reported a `struct_size` smaller than the minimum required layout.
    #[error("{context}: struct_size {actual} is smaller than minimum required {min_required}")]
    InvalidStructSize {
        /// VTable name being validated.
        context: &'static str,
        /// `struct_size` value read at offset 0.
        actual: u32,
        /// Minimum required byte size.
        min_required: usize,
    },

    /// Host and plugin C ABI versions are incompatible.
    #[error("ABI mismatch: plugin {plugin_major}.{plugin_minor} is incompatible with host {host_major}.{host_minor}")]
    AbiMismatch {
        /// Plugin major version.
        plugin_major: u32,
        /// Plugin minor version.
        plugin_minor: u32,
        /// Host major version.
        host_major: u32,
        /// Host minor version.
        host_minor: u32,
    },

    /// A queried domain vtable reported an incompatible packed major/minor version.
    #[error("domain '{domain}' version 0x{actual:08x} is incompatible with required minimum 0x{min_required:08x}")]
    DomainVersionMismatch {
        /// Domain name being validated.
        domain: &'static str,
        /// Packed version reported by the host vtable.
        actual: u32,
        /// Minimum packed version requested by the caller.
        min_required: u32,
    },

    /// A required vtable function pointer was `NULL` (`None`).
    #[error("{context}: required function pointer '{field}' is null")]
    MissingFunctionPointer {
        /// VTable name.
        context: &'static str,
        /// Name of the null function pointer field.
        field: &'static str,
    },

    /// Another mod holds the lease asked for.
    #[error("lease '{kind}' is held by '{holder}' ({tag})")]
    LeaseHeld {
        /// The kind asked for.
        kind: String,
        /// The holder's mod ID.
        holder: String,
        /// The holder's tag, possibly empty.
        tag: String,
    },

    /// The host returned a non-`Ok` [`FablexStatus`] code.
    #[error("host operation '{operation}' failed with status {status}")]
    HostStatus {
        /// Host operation name.
        operation: &'static str,
        /// Decoded `FablexStatus` variant.
        status: FablexStatus,
        /// Raw numeric discriminant.
        code: i32,
    },

    /// Host violated the two-call buffer sizing protocol or exceeded safe size caps.
    #[error("host buffer sizing protocol error during '{operation}': {detail}")]
    BufferSizing {
        /// Host operation name.
        operation: &'static str,
        /// Description of the protocol violation.
        detail: String,
    },

    /// Host returned invalid UTF-8 bytes where a UTF-8 string was required.
    #[error("host returned invalid UTF-8 during '{operation}': {source}")]
    InvalidUtf8 {
        /// Host operation name.
        operation: &'static str,
        /// Underlying UTF-8 decoding error.
        #[source]
        source: std::string::FromUtf8Error,
    },

    /// JSON serialization or deserialization failed during an SDK call.
    #[error("JSON error during '{operation}': {source}")]
    Json {
        /// Operation name.
        operation: &'static str,
        /// Underlying `serde_json` error.
        #[source]
        source: serde_json::Error,
    },

    /// Caller supplied an invalid argument to a safe SDK method.
    #[error("{context}: invalid argument ({detail})")]
    InvalidArgument {
        /// Method or context name.
        context: &'static str,
        /// Reason the argument was rejected.
        detail: String,
    },

    /// Layered TOML configuration error.
    #[error(transparent)]
    Config(#[from] ConfigError),

    /// Co-save container or namespace error.
    #[error(transparent)]
    CoSave(#[from] CoSaveError),

    /// Keybind descriptor validation error.
    #[error(transparent)]
    Keybind(#[from] KeybindError),
}

impl SdkError {
    /// Maps this SDK error into a stable C ABI [`FablexStatus`] code.
    #[must_use]
    pub fn to_status(&self) -> FablexStatus {
        match self {
            Self::NullPointer { .. }
            | Self::MisalignedPointer { .. }
            | Self::InvalidStructSize { .. }
            | Self::InvalidArgument { .. }
            | Self::Keybind(_) => FablexStatus::ErrInvalidArg,
            Self::AbiMismatch { .. } => FablexStatus::ErrAbiMismatch,
            Self::DomainVersionMismatch { .. } => FablexStatus::ErrDomainUnavailable,
            Self::HostStatus { status, .. } => *status,
            Self::LeaseHeld { .. } => FablexStatus::ErrConflict,
            Self::Config(ConfigError::InvalidModId { .. })
            | Self::CoSave(
                CoSaveError::InvalidModId { .. }
                | CoSaveError::InvalidSlug { .. }
                | CoSaveError::InvalidNamespacedKey { .. },
            ) => FablexStatus::ErrInvalidArg,
            Self::Config(ConfigError::FileTooLarge { .. })
            | Self::CoSave(
                CoSaveError::ValueTooLarge { .. }
                | CoSaveError::EntryLimitExceeded { .. }
                | CoSaveError::ActorQuotaExceeded { .. }
                | CoSaveError::ModQuotaExceeded { .. }
                | CoSaveError::FileTooLarge { .. },
            ) => FablexStatus::ErrQuotaExceeded,
            Self::Config(ConfigError::Io { .. }) | Self::CoSave(CoSaveError::Io { .. }) => {
                FablexStatus::ErrIo
            }
            Self::MissingFunctionPointer { .. }
            | Self::BufferSizing { .. }
            | Self::InvalidUtf8 { .. }
            | Self::Json { .. }
            | Self::Config(_)
            | Self::CoSave(_) => FablexStatus::ErrInternal,
        }
    }
}
