//! Actor control leases for native plugins: [`HostApi::lease_acquire`] returns a
//! [`LeaseGuard`] that releases the lease when dropped.
//!
//! ```no_run
//! # fn demo(host: &fablex_sdk::HostApi<'_>, npc: u64) -> Result<(), fablex_sdk::SdkError> {
//! use fablex_sdk::{LeasePriority, LeaseSpec, SdkError};
//!
//! let spec = LeaseSpec::actor("actor_control", npc).tag("conversation");
//! match host.lease_acquire(&spec, None::<fn(&fablex_sdk::LeaseEvent)>) {
//!     Ok(guard) => {
//!         // ... drive the NPC; the lease ends when `guard` drops.
//!         drop(guard);
//!     }
//!     Err(SdkError::LeaseHeld { holder, tag, .. }) => {
//!         host.log(fablex_sdk::FablexLogLevel::Info, &format!("busy: {holder} ({tag})"))?;
//!     }
//!     Err(e) => return Err(e),
//! }
//! # let _ = LeasePriority::High;
//! # Ok(())
//! # }
//! ```

use core::ffi::c_void;
use core::mem::ManuallyDrop;
use std::sync::Arc;

use fablex_abi::{FablexStatus, FablexStr};
use serde_json::Value as JsonValue;

use crate::error::SdkError;
use crate::ffi::{read_host_bytes, retain_callback, OwnedCallback};
use crate::host::HostApi;
use crate::link::{CallbackSite, HostLink};

/// Lease priority. Higher takes a lease from lower; equal is refused.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LeasePriority {
    /// Ambient behaviour.
    Low = 0,
    /// The default.
    #[default]
    Normal = 1,
    /// Something the player started.
    High = 2,
}

/// What to lease. Build with [`LeaseSpec::actor`] or [`LeaseSpec::world`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseSpec<'s> {
    /// Built-in kind (`actor_control`, `camera`, `input`, `time_scale`, `ai_pause`,
    /// `equipment_hide`) or `<mod_id>:<name>`.
    pub kind: &'s str,
    /// Persistent actor ID, or `0` for a world-wide lease.
    pub actor: u64,
    /// Optional sub-key (`""` for none). For `equipment_hide`, the slot name.
    pub key: &'s str,
    /// Priority.
    pub priority: LeasePriority,
    /// Shown to refused mods and in `actor explain` (at most 64 bytes).
    pub tag: &'s str,
    /// `equipment_hide` only: `cosmetic`, `gameplay` or `scene`.
    pub intent: &'s str,
}

impl<'s> LeaseSpec<'s> {
    /// A lease of `kind` on actor `actor`.
    #[must_use]
    pub const fn actor(kind: &'s str, actor: u64) -> Self {
        Self {
            kind,
            actor,
            key: "",
            priority: LeasePriority::Normal,
            tag: "",
            intent: "",
        }
    }

    /// A world-wide lease of `kind` (`camera`, `input`, `time_scale`).
    #[must_use]
    pub const fn world(kind: &'s str) -> Self {
        Self::actor(kind, 0)
    }

    /// Sets the sub-key.
    #[must_use]
    pub const fn key(mut self, key: &'s str) -> Self {
        self.key = key;
        self
    }

    /// Sets the priority.
    #[must_use]
    pub const fn priority(mut self, p: LeasePriority) -> Self {
        self.priority = p;
        self
    }

    /// Sets the tag.
    #[must_use]
    pub const fn tag(mut self, tag: &'s str) -> Self {
        self.tag = tag;
        self
    }

    /// Sets the hide intent (`equipment_hide`).
    #[must_use]
    pub const fn intent(mut self, intent: &'s str) -> Self {
        self.intent = intent;
        self
    }
}

/// An involuntary release, passed to the `on_release` callback.
#[derive(Debug, Clone, PartialEq)]
pub struct LeaseEvent {
    /// The lease's token.
    pub token: u64,
    /// `preempted`, `save_load`, `despawn` or `takeover`.
    pub reason: String,
    /// The whole event (`kind`, `actor`, `key`, `by`, `by_tag`, `detail`...).
    pub json: JsonValue,
}

type LeaseReleaseFn = unsafe extern "C" fn(*mut c_void, FablexStr, u64) -> FablexStatus;

/// The `on_release` closure. The guard (or the cleanup sink) holds one count for the host, and
/// each call holds its own, so a guard dropped inside its own `on_release` does not free the
/// closure that is running.
struct ReleaseCallback {
    site: CallbackSite,
    func: Box<dyn Fn(&LeaseEvent) + Send + Sync>,
}

#[allow(unsafe_code)]
unsafe extern "C" fn release_trampoline(user_data: *mut c_void, token: u64, json: FablexStr) {
    if user_data.is_null() {
        return;
    }
    let ptr = user_data.cast::<ReleaseCallback>().cast_const();
    // SAFETY: `ptr` came from `Arc::into_raw`, and the host's count is alive while the host may
    // call this, so taking a second count for this call is sound.
    let callback = unsafe {
        Arc::increment_strong_count(ptr);
        Arc::from_raw(ptr)
    };
    callback.site.run(|| {
        // SAFETY: the host passes valid UTF-8 alive for this call.
        let text = unsafe { json.as_str() }.unwrap_or("{}");
        let json: JsonValue = serde_json::from_str(text).unwrap_or(JsonValue::Null);
        let reason = json
            .get("reason")
            .and_then(JsonValue::as_str)
            .unwrap_or_default()
            .to_owned();
        (callback.func)(&LeaseEvent {
            token,
            reason,
            json,
        });
    });
}

/// A held lease. Dropping it releases the lease (if still held) and frees the callback. Dropped
/// on another thread, the lease ends on the next frame.
pub struct LeaseGuard {
    link: HostLink,
    lease_release: LeaseReleaseFn,
    token: u64,
    callback: Option<OwnedCallback>,
    sink: Option<*const std::sync::Mutex<Vec<OwnedCallback>>>,
}

// SAFETY: the callback is `Send + Sync`, and the sink behind the pointer is a `Mutex` that lives
// until the plugin unloads.
#[allow(unsafe_code)]
unsafe impl Send for LeaseGuard {}

impl std::fmt::Debug for LeaseGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LeaseGuard")
            .field("mod_id", &self.link.mod_id)
            .field("token", &self.token)
            .finish_non_exhaustive()
    }
}

impl LeaseGuard {
    /// The lease token.
    #[must_use]
    pub const fn token(&self) -> u64 {
        self.token
    }

    /// Releases now. `Ok(false)` when it had already ended (preempted, save load...).
    ///
    /// # Errors
    /// [`SdkError::HostStatus`] for anything but "not held". `ErrConflict` means that this is not
    /// the frame thread: the lease then ends on the next frame.
    pub fn release(mut self) -> Result<bool, SdkError> {
        self.release_inner()
    }

    /// Keeps the lease past this guard: it lasts until [`HostApi::lease_release`] with
    /// [`Self::token`], an involuntary release, or unload. Returns the token.
    #[must_use]
    pub fn into_token(mut self) -> u64 {
        if let Some(cb) = self.callback.take() {
            // SAFETY: the sink pointer came from the `HostApi` that made this guard and lives
            // until the plugin unloads.
            #[allow(unsafe_code)]
            let sink = self.sink.map(|p| unsafe { &*p });
            retain_callback(sink, cb);
        }
        core::mem::take(&mut self.token)
    }

    fn release_inner(&mut self) -> Result<bool, SdkError> {
        let token = core::mem::take(&mut self.token);
        if token == 0 {
            return Ok(false);
        }
        let release = self.lease_release;
        let released = release_lease(&self.link, release, token);
        // The host can call the callback for as long as it has the lease, so the closure is freed
        // only once the lease is gone. If that never happens it stays in memory.
        let callback = ManuallyDrop::new(self.callback.take());
        if released.is_ok() {
            drop(ManuallyDrop::into_inner(callback));
        } else {
            let link = self.link.clone();
            let _ = self.link.run_on_frame_thread(Box::new(move || {
                if release_lease(&link, release, token).is_ok() {
                    drop(ManuallyDrop::into_inner(callback));
                }
            }));
        }
        released
    }
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        let _ = self.release_inner();
    }
}

#[allow(unsafe_code)]
fn release_lease(link: &HostLink, release: LeaseReleaseFn, token: u64) -> Result<bool, SdkError> {
    // SAFETY: validated host vtable function pointer and `host_ctx` live until unload.
    match unsafe { release(link.host_ctx, FablexStr::from_str(&link.mod_id), token) } {
        FablexStatus::Ok => Ok(true),
        FablexStatus::ErrNotFound => Ok(false),
        s => Err(SdkError::HostStatus {
            operation: "lease_release",
            status: s,
            code: s.as_i32(),
        }),
    }
}

fn missing(field: &'static str) -> SdkError {
    SdkError::MissingFunctionPointer {
        context: "FablexHostApi (leases)",
        field,
    }
}

impl HostApi<'_> {
    /// Takes an exclusive lease. `on_release` runs only on involuntary release the plugin
    /// survives (preempted, save load, despawn, takeover), after the core removed the lease.
    ///
    /// # Errors
    /// [`SdkError::LeaseHeld`] names the holder. [`SdkError::HostStatus`] otherwise:
    /// `ErrDomainUnavailable` (effect not live on this build), `ErrNotFound` (unknown kind),
    /// `ErrInvalidArg` (bad request), `ErrInternal` (the engine failed to apply the effect).
    #[allow(unsafe_code)]
    pub fn lease_acquire<F>(
        &self,
        spec: &LeaseSpec<'_>,
        on_release: Option<F>,
    ) -> Result<LeaseGuard, SdkError>
    where
        F: Fn(&LeaseEvent) + Send + Sync + 'static,
    {
        let f = self
            .raw()
            .lease_acquire
            .ok_or_else(|| missing("lease_acquire"))?;
        let lease_release = self
            .raw()
            .lease_release
            .ok_or_else(|| missing("lease_release"))?;
        let mod_id = self.mod_id().unwrap_or("");
        let callback = on_release.map(|cb| {
            Arc::into_raw(Arc::new(ReleaseCallback {
                site: CallbackSite::new(
                    self.link(),
                    format!("the on_release handler of lease '{}'", spec.kind),
                ),
                func: Box::new(cb),
            }))
        });
        let mut token = 0u64;
        // SAFETY: validated host vtable; strings live for the call; the callback stays alive
        // while the lease can call it (its count is owned by the guard below).
        let status = unsafe {
            f(
                self.raw().host_ctx,
                FablexStr::from_str(mod_id),
                FablexStr::from_str(spec.kind),
                spec.actor,
                FablexStr::from_str(spec.key),
                spec.priority as u32,
                FablexStr::from_str(spec.tag),
                FablexStr::from_str(spec.intent),
                callback.map(|_| release_trampoline as _),
                callback.map_or(core::ptr::null_mut(), |p| p.cast_mut().cast::<c_void>()),
                &mut token,
            )
        };
        // SAFETY: the count came from `Arc::into_raw` and is dropped exactly once.
        let callback = callback.map(|p| unsafe { OwnedCallback::from_raw_arc(p) });
        match status {
            FablexStatus::Ok => Ok(LeaseGuard {
                link: self.link(),
                lease_release,
                token,
                callback,
                sink: self.cleanup_sink().map(|s| s as *const _),
            }),
            FablexStatus::ErrConflict => {
                drop(callback);
                let holder = self.lease_holder(spec.kind, spec.actor, spec.key)?;
                let get = |k: &str| {
                    holder
                        .as_ref()
                        .and_then(|h| h.get(k))
                        .and_then(JsonValue::as_str)
                        .unwrap_or_default()
                        .to_owned()
                };
                Err(SdkError::LeaseHeld {
                    kind: spec.kind.to_owned(),
                    holder: get("holder"),
                    tag: get("tag"),
                })
            }
            s => Err(SdkError::HostStatus {
                operation: "lease_acquire",
                status: s,
                code: s.as_i32(),
            }),
        }
    }

    /// Who holds `(kind, actor, key)` (`actor` `0` = world-wide, `key` `""` = none), as JSON
    /// (`holder`, `tag`, `priority`, `token`...), or `None` when free.
    ///
    /// # Errors
    /// Host failures other than "not held".
    #[allow(unsafe_code)]
    pub fn lease_holder(
        &self,
        kind: &str,
        actor: u64,
        key: &str,
    ) -> Result<Option<JsonValue>, SdkError> {
        let f = self
            .raw()
            .lease_check
            .ok_or_else(|| missing("lease_check"))?;
        let bytes = read_host_bytes("lease_check", true, |ptr, cap, out_len| {
            // SAFETY: validated host vtable; buffers and strings are valid for the call.
            unsafe {
                f(
                    self.raw().host_ctx,
                    FablexStr::from_str(self.mod_id().unwrap_or("")),
                    FablexStr::from_str(kind),
                    actor,
                    FablexStr::from_str(key),
                    ptr,
                    cap,
                    out_len,
                )
            }
        })?;
        match bytes {
            None => Ok(None),
            Some(b) => serde_json::from_slice(&b)
                .map(Some)
                .map_err(|source| SdkError::Json {
                    operation: "lease_check",
                    source,
                }),
        }
    }

    /// Releases a lease kept with [`LeaseGuard::into_token`]. `Ok(false)` when it had
    /// already ended.
    ///
    /// # Errors
    /// `ErrPermissionDenied` for another mod's token.
    pub fn lease_release(&self, token: u64) -> Result<bool, SdkError> {
        let f = self
            .raw()
            .lease_release
            .ok_or_else(|| missing("lease_release"))?;
        release_lease(&self.link(), f, token)
    }
}
