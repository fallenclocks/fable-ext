//! Morph channels for native plugins: the same `fablex.morphs` values Lua mods write, so a
//! native plugin and a Lua mod writing one channel compose.
//!
//! ```no_run
//! # fn demo(host: &fablex_sdk::HostApi<'_>, npc: u64) -> Result<(), fablex_sdk::SdkError> {
//! use fablex_sdk::MorphOptions;
//!
//! // Grow more muscular over 20 seconds, smoothly; saved with the actor.
//! let now = host.morph_get(npc, "my_mod:muscle")?.unwrap_or(0.0);
//! host.morph_set(npc, "my_mod:muscle", now + 0.1, MorphOptions::over(20.0))?;
//! # Ok(())
//! # }
//! ```

use fablex_abi::{
    FablexStatus, FablexStr, FABLEX_MORPH_LINEAR, FABLEX_MORPH_NOT_APPLIED_YET,
    FABLEX_MORPH_NO_SAVE, FABLEX_MORPH_PENDING,
};

use crate::error::SdkError;
use crate::host::HostApi;

/// How a morph write moves and whether it is saved.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MorphOptions {
    /// Seconds to reach the value (0 = at once, at most 3600).
    pub over: f32,
    /// Straight line instead of easing in and out.
    pub linear: bool,
    /// Kept in the per-actor co-save (default `true`).
    pub save: bool,
}

impl Default for MorphOptions {
    fn default() -> Self {
        Self {
            over: 0.0,
            linear: false,
            save: true,
        }
    }
}

impl MorphOptions {
    /// At once, saved.
    #[must_use]
    pub fn instant() -> Self {
        Self::default()
    }

    /// Eases to the value over `seconds`, saved.
    #[must_use]
    pub fn over(seconds: f32) -> Self {
        Self {
            over: seconds,
            ..Self::default()
        }
    }

    /// Moves at constant speed instead of easing.
    #[must_use]
    pub fn linear(mut self) -> Self {
        self.linear = true;
        self
    }

    /// Keeps the value for this session only.
    #[must_use]
    pub fn unsaved(mut self) -> Self {
        self.save = false;
        self
    }

    fn flags(self) -> u32 {
        let mut f = 0;
        if self.linear {
            f |= FABLEX_MORPH_LINEAR;
        }
        if !self.save {
            f |= FABLEX_MORPH_NO_SAVE;
        }
        f
    }
}

/// What happened to a morph write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MorphStatus {
    /// The actor is loaded; it shows from the next frame.
    Applied,
    /// The actor is not loaded; applied when its model is ready.
    Pending,
    /// The engine side is not live on this build (`morphs.apply` absent); kept and saved.
    NotAppliedYet,
}

fn missing(field: &'static str) -> SdkError {
    SdkError::MissingFunctionPointer {
        context: "FablexHostApi (morphs)",
        field,
    }
}

fn status_err(operation: &'static str, s: FablexStatus) -> SdkError {
    SdkError::HostStatus {
        operation,
        status: s,
        code: s.as_i32(),
    }
}

impl HostApi<'_> {
    /// Sets this plugin's value on morph channel `channel` of actor `actor` (a persistent
    /// actor ID).
    ///
    /// # Errors
    /// `ErrNotFound` when no installed mod declares the channel, `ErrInvalidArg` for a bad
    /// number, `ErrQuotaExceeded` when the per-actor co-save is full.
    #[allow(unsafe_code)]
    pub fn morph_set(
        &self,
        actor: u64,
        channel: &str,
        value: f32,
        opts: MorphOptions,
    ) -> Result<MorphStatus, SdkError> {
        let f = self.raw().morph_set.ok_or_else(|| missing("morph_set"))?;
        let mut out = 0u32;
        // SAFETY: validated host vtable; strings and the out pointer live for the call.
        let status = unsafe {
            f(
                self.raw().host_ctx,
                FablexStr::from_str(self.mod_id().unwrap_or("")),
                actor,
                FablexStr::from_str(channel),
                value,
                opts.over,
                opts.flags(),
                &mut out,
            )
        };
        match status {
            FablexStatus::Ok => Ok(match out {
                FABLEX_MORPH_PENDING => MorphStatus::Pending,
                FABLEX_MORPH_NOT_APPLIED_YET => MorphStatus::NotAppliedYet,
                _ => MorphStatus::Applied,
            }),
            s => Err(status_err("morph_set", s)),
        }
    }

    /// This plugin's own target on `channel`, or `None` when it has not set one.
    ///
    /// # Errors
    /// Host failures.
    #[allow(unsafe_code)]
    pub fn morph_get(&self, actor: u64, channel: &str) -> Result<Option<f32>, SdkError> {
        let f = self.raw().morph_get.ok_or_else(|| missing("morph_get"))?;
        let mut out = 0f32;
        // SAFETY: as above.
        let status = unsafe {
            f(
                self.raw().host_ctx,
                FablexStr::from_str(self.mod_id().unwrap_or("")),
                actor,
                FablexStr::from_str(channel),
                &mut out,
            )
        };
        match status {
            FablexStatus::Ok => Ok(Some(out)),
            FablexStatus::ErrNotFound => Ok(None),
            s => Err(status_err("morph_get", s)),
        }
    }

    /// The composed value of `channel` now (every mod, the body, the default, clamped).
    ///
    /// # Errors
    /// `ErrNotFound` for an unknown channel.
    #[allow(unsafe_code)]
    pub fn morph_value(&self, actor: u64, channel: &str) -> Result<f32, SdkError> {
        let f = self
            .raw()
            .morph_value
            .ok_or_else(|| missing("morph_value"))?;
        let mut out = 0f32;
        // SAFETY: as above.
        let status = unsafe {
            f(
                self.raw().host_ctx,
                FablexStr::from_str(self.mod_id().unwrap_or("")),
                actor,
                FablexStr::from_str(channel),
                &mut out,
            )
        };
        match status {
            FablexStatus::Ok => Ok(out),
            s => Err(status_err("morph_value", s)),
        }
    }

    /// Removes this plugin's value on `channel`, or on every channel with `None`. `Ok(false)`
    /// when it had none.
    ///
    /// # Errors
    /// Host failures.
    #[allow(unsafe_code)]
    pub fn morph_clear(&self, actor: u64, channel: Option<&str>) -> Result<bool, SdkError> {
        let f = self
            .raw()
            .morph_clear
            .ok_or_else(|| missing("morph_clear"))?;
        // SAFETY: as above.
        let status = unsafe {
            f(
                self.raw().host_ctx,
                FablexStr::from_str(self.mod_id().unwrap_or("")),
                actor,
                FablexStr::from_str(channel.unwrap_or("")),
            )
        };
        match status {
            FablexStatus::Ok => Ok(true),
            FablexStatus::ErrNotFound => Ok(false),
            s => Err(status_err("morph_clear", s)),
        }
    }
}
