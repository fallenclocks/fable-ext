//! Safe [`FablexPlugin`] trait, double-free/UAF-proof opaque handle registry,
//! panic-trapping FFI trampolines, and [`crate::export_fablex_plugin!`] macro.

use core::ffi::c_void;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, TryLockError};

use fablex_abi::{
    FablexHostApi, FablexPluginVTable, FablexStatus, FablexStr, FABLEX_ABI_MAJOR, FABLEX_ABI_MINOR,
};

use crate::config::validate_mod_id;
use crate::error::SdkError;
use crate::ffi::{catch_ffi_panic, OwnedCallback};
use crate::host::HostApi;

/// Safe Rust trait implemented by Tier 3 native FableExt plugins.
///
/// Export the implementing type via [`crate::export_fablex_plugin!`]. Every lifecycle
/// callback is invoked behind a `std::panic::catch_unwind` FFI barrier so Rust panics
/// never unwind across `extern "C"`.
pub trait FablexPlugin: Send + 'static {
    /// Returns the plugin's canonical lowercase `mod_id` matching `manifest.json`.
    fn mod_id(&self) -> &str;

    /// Invoked immediately after plugin entry so the plugin may inspect config,
    /// query `0.x-experimental` domains, and subscribe to events or domain hooks.
    fn on_register(&mut self, host: &HostApi<'_>) -> Result<(), SdkError> {
        let _ = host;
        Ok(())
    }

    /// Invoked prior to world initialization completing.
    fn on_world_pre_init(&mut self) -> Result<(), SdkError> {
        Ok(())
    }

    /// Invoked once the game world is active and ready.
    fn on_world_ready(&mut self) -> Result<(), SdkError> {
        Ok(())
    }

    /// Invoked once per frame with the elapsed delta time in seconds.
    fn on_tick(&mut self, dt_seconds: f32) -> Result<(), SdkError> {
        let _ = dt_seconds;
        Ok(())
    }

    /// Invoked during shutdown or rollback prior to dropping the plugin instance.
    fn on_unload(&mut self) -> Result<(), SdkError> {
        Ok(())
    }
}

struct PluginSlot {
    /// Reference-counted immutable heap string backing `FablexPluginVTable::mod_id`
    /// for the slot lifetime (avoids `Box<str>` unique/noalias aliasing retags).
    mod_id: Arc<str>,
    plugin: Mutex<Option<Box<dyn FablexPlugin>>>,
    /// Separate mutex so registering subscriptions inside `on_register` never deadlocks.
    subscriptions: Mutex<Vec<OwnedCallback>>,
}

static NEXT_PLUGIN_ID: AtomicUsize = AtomicUsize::new(1);
static PLUGIN_REGISTRY: OnceLock<Mutex<HashMap<usize, Arc<PluginSlot>>>> = OnceLock::new();

thread_local! {
    static ACTIVE_PLUGIN_IDS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

fn is_plugin_active_on_current_thread(id: usize) -> bool {
    ACTIVE_PLUGIN_IDS
        .try_with(|ids| ids.borrow().contains(&id))
        .unwrap_or(false)
}

/// Unwind-safe RAII guard tracking active plugin IDs on the current thread so
/// synchronous same-thread re-entrant `on_unload` returns `ErrConflict` immediately
/// instead of deadlocking on `slot.plugin.lock()`.
struct ActivePluginGuard {
    id: usize,
}

impl ActivePluginGuard {
    fn enter(id: usize) -> Self {
        let _ = ACTIVE_PLUGIN_IDS.try_with(|ids| ids.borrow_mut().push(id));
        Self { id }
    }
}

impl Drop for ActivePluginGuard {
    fn drop(&mut self) {
        let _ = ACTIVE_PLUGIN_IDS.try_with(|ids| {
            let mut stack = ids.borrow_mut();
            if let Some(pos) = stack.iter().rposition(|&active_id| active_id == self.id) {
                stack.remove(pos);
            }
        });
    }
}

fn registry() -> &'static Mutex<HashMap<usize, Arc<PluginSlot>>> {
    PLUGIN_REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn allocate_plugin_id() -> Option<usize> {
    let mut cur = NEXT_PLUGIN_ID.load(Ordering::Relaxed);
    loop {
        let next = cur.checked_add(1)?;
        match NEXT_PLUGIN_ID.compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed)
        {
            Ok(id) => return (id != 0).then_some(id),
            Err(observed) => cur = observed,
        }
    }
}

fn lookup_slot(ctx: *mut c_void) -> Result<(usize, Arc<PluginSlot>), FablexStatus> {
    if ctx.is_null() {
        return Err(FablexStatus::ErrInvalidArg);
    }
    let id = ctx as usize;
    let guard = registry().lock().unwrap_or_else(|p| p.into_inner());
    guard
        .get(&id)
        .cloned()
        .map(|slot| (id, slot))
        .ok_or(FablexStatus::ErrNotFound)
}

#[allow(unsafe_code)]
unsafe extern "C" fn trampoline_on_register(
    plugin_ctx: *mut c_void,
    host: *const FablexHostApi,
) -> FablexStatus {
    catch_ffi_panic(|| {
        let (id, slot) = match lookup_slot(plugin_ctx) {
            Ok(found) => found,
            Err(status) => return status,
        };
        let _active_guard = ActivePluginGuard::enter(id);
        let mut guard = match slot.plugin.try_lock() {
            Ok(g) => g,
            Err(TryLockError::WouldBlock) => return FablexStatus::ErrConflict,
            Err(TryLockError::Poisoned(_)) => return FablexStatus::ErrInternal,
        };
        let Some(plugin) = guard.as_mut() else {
            return FablexStatus::ErrNotFound;
        };

        // SAFETY: Host passes a `FablexHostApi` pointer valid for the duration of `on_register`;
        // `HostApi::from_raw_for_mod` validates null, alignment, `struct_size`, and ABI versions first.
        let safe_host = match unsafe { HostApi::from_raw_for_mod(host, &slot.mod_id) } {
            Ok(h) => h.with_cleanup_sink(&slot.subscriptions),
            Err(err) => return err.to_status(),
        };

        match plugin.on_register(&safe_host) {
            Ok(()) => FablexStatus::Ok,
            Err(err) => err.to_status(),
        }
    })
}

#[allow(unsafe_code)]
unsafe extern "C" fn trampoline_on_world_pre_init(plugin_ctx: *mut c_void) -> FablexStatus {
    catch_ffi_panic(|| {
        let (id, slot) = match lookup_slot(plugin_ctx) {
            Ok(found) => found,
            Err(status) => return status,
        };
        let _active_guard = ActivePluginGuard::enter(id);
        let mut guard = match slot.plugin.try_lock() {
            Ok(g) => g,
            Err(TryLockError::WouldBlock) => return FablexStatus::ErrConflict,
            Err(TryLockError::Poisoned(_)) => return FablexStatus::ErrInternal,
        };
        let Some(plugin) = guard.as_mut() else {
            return FablexStatus::ErrNotFound;
        };
        match plugin.on_world_pre_init() {
            Ok(()) => FablexStatus::Ok,
            Err(err) => err.to_status(),
        }
    })
}

#[allow(unsafe_code)]
unsafe extern "C" fn trampoline_on_world_ready(plugin_ctx: *mut c_void) -> FablexStatus {
    catch_ffi_panic(|| {
        let (id, slot) = match lookup_slot(plugin_ctx) {
            Ok(found) => found,
            Err(status) => return status,
        };
        let _active_guard = ActivePluginGuard::enter(id);
        let mut guard = match slot.plugin.try_lock() {
            Ok(g) => g,
            Err(TryLockError::WouldBlock) => return FablexStatus::ErrConflict,
            Err(TryLockError::Poisoned(_)) => return FablexStatus::ErrInternal,
        };
        let Some(plugin) = guard.as_mut() else {
            return FablexStatus::ErrNotFound;
        };
        match plugin.on_world_ready() {
            Ok(()) => FablexStatus::Ok,
            Err(err) => err.to_status(),
        }
    })
}

#[allow(unsafe_code)]
unsafe extern "C" fn trampoline_on_tick(plugin_ctx: *mut c_void, dt_seconds: f32) -> FablexStatus {
    catch_ffi_panic(|| {
        let (id, slot) = match lookup_slot(plugin_ctx) {
            Ok(found) => found,
            Err(status) => return status,
        };
        let _active_guard = ActivePluginGuard::enter(id);
        let mut guard = match slot.plugin.try_lock() {
            Ok(g) => g,
            Err(TryLockError::WouldBlock) => return FablexStatus::ErrConflict,
            Err(TryLockError::Poisoned(_)) => return FablexStatus::ErrInternal,
        };
        let Some(plugin) = guard.as_mut() else {
            return FablexStatus::ErrNotFound;
        };
        match plugin.on_tick(dt_seconds) {
            Ok(()) => FablexStatus::Ok,
            Err(err) => err.to_status(),
        }
    })
}

#[allow(unsafe_code)]
unsafe extern "C" fn trampoline_on_unload(plugin_ctx: *mut c_void) -> FablexStatus {
    catch_ffi_panic(|| {
        if plugin_ctx.is_null() {
            return FablexStatus::ErrInvalidArg;
        }
        let id = plugin_ctx as usize;

        // Reject synchronous same-thread re-entrant `on_unload` BEFORE removing `id`
        // from `PLUGIN_REGISTRY`, preventing deadlock while keeping the plugin registered
        // so the outer lifecycle/unload still completes cleanly and drops once.
        if is_plugin_active_on_current_thread(id) {
            return FablexStatus::ErrConflict;
        }

        // Atomically remove the opaque token first so duplicate unload or concurrent
        // post-unload callbacks immediately return ErrNotFound (zero double-free / UAF).
        let slot = {
            let mut guard = registry().lock().unwrap_or_else(|p| p.into_inner());
            guard.remove(&id)
        };
        let Some(slot) = slot else {
            return FablexStatus::ErrNotFound;
        };

        let _active_guard = ActivePluginGuard::enter(id);

        // Recover cleanly even if a prior callback panicked and poisoned the mutex.
        let plugin_box = {
            let mut guard = slot.plugin.lock().unwrap_or_else(|p| p.into_inner());
            guard.take()
        };

        let mut final_status = FablexStatus::Ok;

        if let Some(mut plugin) = plugin_box {
            let unload_status = catch_ffi_panic(|| match plugin.on_unload() {
                Ok(()) => FablexStatus::Ok,
                Err(err) => err.to_status(),
            });
            if unload_status.is_err() {
                final_status = unload_status;
            }

            // Explicitly drop plugin inside a second panic barrier so panicking `Drop`
            // never unwinds across `extern "C"` and never skips subscription cleanup.
            let drop_panicked =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(plugin)))
                    .is_err();
            if drop_panicked {
                final_status = FablexStatus::ErrInternal;
            }
        }

        // Release all registered event/domain callback closures inside a panic barrier.
        let subs_panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut subs = slot.subscriptions.lock().unwrap_or_else(|p| p.into_inner());
            subs.clear();
        }))
        .is_err();
        if subs_panicked {
            final_status = FablexStatus::ErrInternal;
        }

        final_status
    })
}

/// Internal runtime helper invoked by [`crate::export_fablex_plugin!`].
///
/// # Safety
///
/// `host` must be null or point to a valid `FablexHostApi` for this call, and
/// `out_vtable` must be null or point to writable aligned storage for `FablexPluginVTable`.
#[doc(hidden)]
#[allow(unsafe_code)]
pub unsafe fn plugin_entry_impl<P, F>(
    host: *const FablexHostApi,
    out_vtable: *mut FablexPluginVTable,
    ctor: F,
) -> FablexStatus
where
    P: FablexPlugin,
    F: FnOnce() -> P,
{
    catch_ffi_panic(|| {
        // SAFETY: `HostApi::from_raw` validates null, alignment, offset-0 `struct_size`, and ABI.
        if let Err(err) = unsafe { HostApi::from_raw(host) } {
            return err.to_status();
        }
        if out_vtable.is_null() {
            return FablexStatus::ErrInvalidArg;
        }
        if !(out_vtable as usize).is_multiple_of(core::mem::align_of::<FablexPluginVTable>()) {
            return FablexStatus::ErrInvalidArg;
        }

        let plugin = ctor();
        let mod_id_str = plugin.mod_id();
        if validate_mod_id(mod_id_str).is_err() {
            return FablexStatus::ErrInvalidArg;
        }
        let mod_id: Arc<str> = Arc::from(mod_id_str);

        let Some(id) = allocate_plugin_id() else {
            return FablexStatus::ErrInternal;
        };

        let slot = Arc::new(PluginSlot {
            mod_id,
            plugin: Mutex::new(Some(Box::new(plugin))),
            subscriptions: Mutex::new(Vec::new()),
        });
        // Derive `FablexStr` AFTER `Arc::new(...)` from the reference-counted `Arc<str>`
        // allocation so moving `Arc<PluginSlot>` into `PLUGIN_REGISTRY` never retags or
        // invalidates `mod_id_abi.ptr` under Stacked Borrows / LLVM `noalias`.
        let mod_id_abi = FablexStr::from_str(&slot.mod_id);

        {
            let mut guard = registry().lock().unwrap_or_else(|p| p.into_inner());
            guard.insert(id, slot);
        }

        let vtable = FablexPluginVTable {
            struct_size: core::mem::size_of::<FablexPluginVTable>() as u32,
            abi_major: FABLEX_ABI_MAJOR,
            abi_minor: FABLEX_ABI_MINOR,
            plugin_ctx: core::ptr::without_provenance_mut(id),
            mod_id: mod_id_abi,
            on_register: Some(trampoline_on_register),
            on_world_pre_init: Some(trampoline_on_world_pre_init),
            on_world_ready: Some(trampoline_on_world_ready),
            on_tick: Some(trampoline_on_tick),
            on_unload: Some(trampoline_on_unload),
        };

        // SAFETY: `out_vtable` was verified non-null and properly aligned; using `ptr::write`
        // safely initializes potentially uninitialized caller storage without reading it first.
        unsafe { out_vtable.write(vtable) };
        FablexStatus::Ok
    })
}

/// Exports the required `fablex_plugin_entry` C ABI entry point for a [`FablexPlugin`].
///
/// The `mod_id` field populated in `out_vtable` borrows plugin-owned storage valid
/// until `on_unload` completes; hosts MUST copy `mod_id` prior to unloading and MUST
/// NOT dereference it post-unload.
///
/// Use a single type argument for a plugin that implements [`Default`].
/// ```
/// #[derive(Default)]
/// struct MyPlugin;
/// impl fablex_sdk::FablexPlugin for MyPlugin {
///     fn mod_id(&self) -> &str { "my_plugin" }
/// }
/// fablex_sdk::export_fablex_plugin!(MyPlugin);
/// ```
/// Supply a constructor when the plugin needs custom initial state.
/// ```
/// struct MyPlugin { level: u32 }
/// impl MyPlugin { fn new() -> Self { Self { level: 1 } } }
/// impl fablex_sdk::FablexPlugin for MyPlugin {
///     fn mod_id(&self) -> &str { "my_plugin" }
/// }
/// fablex_sdk::export_fablex_plugin!(MyPlugin, MyPlugin::new);
/// ```
#[macro_export]
macro_rules! export_fablex_plugin {
    ($plugin_ty:ty $(,)?) => {
        $crate::export_fablex_plugin!(
            $plugin_ty,
            <$plugin_ty as ::core::default::Default>::default
        );
    };
    ($plugin_ty:ty, $ctor:expr $(,)?) => {
        /// FableExt Tier 3 native plugin C ABI entry point.
        ///
        /// The `mod_id` slice populated in `out_vtable` borrows plugin-owned storage
        /// valid until `on_unload` completes; hosts must copy it before unloading and
        /// never dereference it post-unload.
        ///
        /// # Safety
        ///
        /// `host` must be null or point to a valid, initialized `FablexHostApi` for the
        /// duration of this call, and `out_vtable` must be null or point to writable
        /// storage for a `FablexPluginVTable`.
        #[no_mangle]
        #[allow(unsafe_code)]
        pub unsafe extern "C" fn fablex_plugin_entry(
            host: *const $crate::__private::FablexHostApi,
            out_vtable: *mut $crate::__private::FablexPluginVTable,
        ) -> $crate::__private::FablexStatus {
            // SAFETY: Caller upholds the documented C ABI preconditions on `host` and
            // `out_vtable`; `plugin_entry_impl` validates null, alignment, offset-0
            // `struct_size`, and ABI compatibility before dereferencing either pointer.
            unsafe {
                $crate::__private::plugin_entry_impl::<$plugin_ty, _>(host, out_vtable, $ctor)
            }
        }
    };
}
