//! Structured errors and locked `FX-E3xx` error codes for engine bridge operations.

use fablex_abi::FablexStatus;

/// Locked structured error code for unresolved byte-pattern signatures (`FX-E302`).
pub const ERROR_CODE_SIGNATURE_UNRESOLVED: &str = "FX-E302";

/// Structured error code for byte-pattern signatures that match more than once (`FX-E303`).
pub const ERROR_CODE_SIGNATURE_AMBIGUOUS: &str = "FX-E303";

/// Locked structured error code for disabled DX12 UI overlay safe mode (`FX-E310`).
pub const ERROR_CODE_OVERLAY_DISABLED: &str = "FX-E310";

/// Structured error code for DX12 device-removed or reset failures (`FX-E312`).
pub const ERROR_CODE_DEVICE_REMOVED: &str = "FX-E312";

/// Convenience result alias for bridge operations.
pub type BridgeResult<T> = Result<T, BridgeError>;

/// Errors returned by [`crate::EngineBridge`], [`crate::FableRpgBridge`], and value parsers.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BridgeError {
    /// Virtual path failed locked `schemas/*.schema.json` `$defs/vpath` validation.
    #[error("invalid virtual path '{input}': {reason}")]
    InvalidVPath {
        /// The rejected virtual path input.
        input: String,
        /// Explanation of the constraint violated.
        reason: String,
    },

    /// IDA-style hex/wildcard byte pattern failed validation.
    #[error("invalid byte pattern '{input}': {reason}")]
    InvalidBytePattern {
        /// The rejected byte pattern string.
        input: String,
        /// Explanation of the syntax or semantic error.
        reason: String,
    },

    /// Byte-pattern signature could not be resolved on the active game build (`FX-E302`).
    #[error("FX-E302: signature '{pattern}' could not be resolved on active build")]
    SignatureUnresolved {
        /// Canonical pattern text that failed to resolve.
        pattern: String,
    },

    /// Byte-pattern signature matched more than once, so no address is trusted (`FX-E303`).
    #[error("FX-E303: signature '{pattern}' is ambiguous ({} matches, first at {:#X?})", offsets.len(), offsets)]
    SignatureAmbiguous {
        /// Canonical pattern text that matched more than once.
        pattern: String,
        /// Up to [`crate::pattern::MAX_REPORTED_MATCHES`] match offsets.
        offsets: Vec<usize>,
    },

    /// DX12 UI overlay is disabled via safe-mode fallback (`FX-E310`).
    #[error("FX-E310: UI overlay is disabled ({reason})")]
    OverlayDisabled {
        /// Reason the overlay is disabled.
        reason: String,
    },

    /// Graphics device was removed or reset (`FX-E312`).
    #[error("FX-E312: graphics device removed or reset ({reason})")]
    DeviceRemoved {
        /// Reason or HRESULT context for the device removal.
        reason: String,
    },

    /// Requested `0.x-experimental` RPG domain is unavailable or degraded.
    #[error("RPG domain '{domain}' is unavailable: {reason}")]
    DomainUnavailable {
        /// Canonical domain name (`"character"`, `"ui"`, etc.).
        domain: &'static str,
        /// Reason the domain is unavailable.
        reason: String,
    },

    /// A gameplay call is not mapped to an engine function on the active build.
    #[error("gameplay feature '{feature}' is unavailable: {reason}")]
    GameplayUnavailable {
        /// Feature name (`"player"`, `"inventory"`, `"stats"`, or a finer-grained name).
        feature: &'static str,
        /// Reason the feature is unavailable.
        reason: String,
    },

    /// A well-formed item or stat ID is not present in the active ID table.
    #[error("unknown {kind} ID '{id}' (not in the ID table for this build)")]
    UnknownGameplayId {
        /// ID kind (`"item"` or `"stat"`).
        kind: &'static str,
        /// The namespaced ID that failed to resolve.
        id: String,
    },

    /// Virtual override mount failed.
    #[error("failed to mount virtual override at '{vpath}': {reason}")]
    MountFailed {
        /// Target virtual path that failed to mount.
        vpath: String,
        /// Cause of the mount failure.
        reason: String,
    },

    /// Supplied opaque handle does not refer to an active registration.
    #[error("unknown {kind} handle: {handle}")]
    UnknownHandle {
        /// Handle kind (`"override"`, `"callback"`, `"ui_panel"`, etc.).
        kind: &'static str,
        /// Numeric raw handle value.
        handle: u64,
    },

    /// Caller supplied an invalid argument to a bridge method.
    #[error("invalid argument '{param}': {reason}")]
    InvalidArgument {
        /// Parameter name.
        param: &'static str,
        /// Explanation of why the value was rejected.
        reason: String,
    },

    /// Callback execution failed on a hook point.
    #[error("callback failure on {hook_point}: {reason}")]
    CallbackFailed {
        /// Display name of the hook point.
        hook_point: String,
        /// Description of the failure.
        reason: String,
    },

    /// Uncategorized internal bridge error.
    #[error("internal bridge error: {reason}")]
    Internal {
        /// Failure details.
        reason: String,
    },
}

impl BridgeError {
    /// Returns the locked structured FableExt error code (`FX-E3xx`) when applicable.
    #[must_use]
    pub const fn error_code(&self) -> Option<&'static str> {
        match self {
            Self::SignatureUnresolved { .. } => Some(ERROR_CODE_SIGNATURE_UNRESOLVED),
            Self::SignatureAmbiguous { .. } => Some(ERROR_CODE_SIGNATURE_AMBIGUOUS),
            Self::OverlayDisabled { .. } => Some(ERROR_CODE_OVERLAY_DISABLED),
            Self::DeviceRemoved { .. } => Some(ERROR_CODE_DEVICE_REMOVED),
            Self::InvalidVPath { .. }
            | Self::InvalidBytePattern { .. }
            | Self::DomainUnavailable { .. }
            | Self::GameplayUnavailable { .. }
            | Self::UnknownGameplayId { .. }
            | Self::MountFailed { .. }
            | Self::UnknownHandle { .. }
            | Self::InvalidArgument { .. }
            | Self::CallbackFailed { .. }
            | Self::Internal { .. } => None,
        }
    }

    /// Maps this bridge error into a stable C ABI [`FablexStatus`] code.
    #[must_use]
    pub const fn to_abi_status(&self) -> FablexStatus {
        match self {
            Self::InvalidVPath { .. }
            | Self::InvalidBytePattern { .. }
            | Self::InvalidArgument { .. } => FablexStatus::ErrInvalidArg,
            Self::SignatureUnresolved { .. }
            | Self::SignatureAmbiguous { .. }
            | Self::UnknownHandle { .. }
            | Self::UnknownGameplayId { .. } => FablexStatus::ErrNotFound,
            Self::OverlayDisabled { .. }
            | Self::DomainUnavailable { .. }
            | Self::GameplayUnavailable { .. } => FablexStatus::ErrDomainUnavailable,
            Self::MountFailed { .. } => FablexStatus::ErrIo,
            Self::DeviceRemoved { .. } | Self::CallbackFailed { .. } | Self::Internal { .. } => {
                FablexStatus::ErrInternal
            }
        }
    }
}
