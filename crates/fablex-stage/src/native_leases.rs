//! Host functions for actor control leases (`lease_acquire`, `lease_release`, `lease_check`),
//! appended to [`FablexHostApi`](fablex_abi::FablexHostApi). Native and Lua mods share one
//! [`LeaseService`](fablex_bridge_api::LeaseService), so a Lua mod is refused a lease a native
//! plugin holds and the other way round.

#![allow(unsafe_code)]

use std::ffi::{c_void, CString};

use fablex_abi::{FablexLeaseReleasedFn, FablexStatus, FablexStr};
use fablex_bridge_api::{
    HideIntent, LeaseCallback, LeaseError, LeaseKey, LeasePriority, LeaseRequest, LeaseToken,
    ModSide, PersistentActorId,
};

use crate::native_loader::{
    call_closure_seh_guarded, catch_host_status, copy_bytes_two_call, NativeHostContext,
};
use crate::timing::{timed_native_call, NativeTimings};

unsafe fn ctx_ref<'a>(raw: *mut c_void) -> Option<&'a NativeHostContext> {
    if raw.is_null() {
        return None;
    }
    // SAFETY: `host_ctx` points to the boxed `NativeHostContext` owned by the plugin manager.
    Some(unsafe { &*raw.cast::<NativeHostContext>() })
}

fn status_for(err: &LeaseError) -> FablexStatus {
    match err {
        LeaseError::Refused { .. } => FablexStatus::ErrConflict,
        LeaseError::Unsupported { .. } => FablexStatus::ErrDomainUnavailable,
        LeaseError::UnknownKind(_) | LeaseError::NotHeld(_) => FablexStatus::ErrNotFound,
        LeaseError::NotYourKind { .. } | LeaseError::NotOwner { .. } => {
            FablexStatus::ErrPermissionDenied
        }
        LeaseError::EffectFailed(_) => FablexStatus::ErrInternal,
        LeaseError::Invalid(_) => FablexStatus::ErrInvalidArg,
    }
}

fn key_from(kind: &str, actor_id: u64, key: &str) -> LeaseKey {
    LeaseKey {
        kind: kind.to_owned(),
        actor: (actor_id != 0).then_some(PersistentActorId(actor_id)),
        key: (!key.is_empty()).then(|| key.to_owned()),
    }
}

/// Wraps a native release callback under SEH + breadcrumbs. It runs only for reasons the holder survives.
fn native_callback(
    owner: String,
    mod_id_c: CString,
    timings: NativeTimings,
    func: FablexLeaseReleasedFn,
    user_data: *mut c_void,
) -> Option<LeaseCallback> {
    let func = func?;
    let ud = user_data as usize;
    Some(Box::new(move |ev| {
        if !ev.reason.notifies_holder() {
            return;
        }
        let json = serde_json::to_string(ev).unwrap_or_default();
        let token = ev.lease.token.0;
        // SAFETY: the plugin registered `func`/`user_data` and keeps them valid while it is
        // loaded; its leases are released (without this call) before it unloads.
        timed_native_call(
            &timings,
            &owner,
            || format!("lease_released {}", ev.lease.key.kind),
            || {
                let _ = call_closure_seh_guarded(&mod_id_c, c"lease_released", || {
                    unsafe {
                        func(ud as *mut c_void, token, FablexStr::from_str(&json));
                    }
                    0
                });
            },
        );
    }))
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe extern "C" fn host_lease_acquire(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    kind: FablexStr,
    actor_id: u64,
    key: FablexStr,
    priority: u32,
    tag: FablexStr,
    intent: FablexStr,
    on_release: FablexLeaseReleasedFn,
    user_data: *mut c_void,
    out_token: *mut u64,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { ctx_ref(host_ctx) }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if let Err(st) = ctx.interop_state.check_frame_thread() {
            return st;
        }
        let (Ok(mod_str), Ok(kind), Ok(key), Ok(tag), Ok(intent)) = (
            unsafe { mod_id.as_str() },
            unsafe { kind.as_str() },
            unsafe { key.as_str() },
            unsafe { tag.as_str() },
            unsafe { intent.as_str() },
        ) else {
            return FablexStatus::ErrInvalidArg;
        };
        let Ok(mod_id_c) = CString::new(mod_str) else {
            return FablexStatus::ErrInvalidArg;
        };
        let Some(priority) = LeasePriority::from_u32(priority) else {
            return FablexStatus::ErrInvalidArg;
        };
        let intent = if intent.is_empty() {
            None
        } else {
            match HideIntent::parse(intent) {
                Some(i) => Some(i),
                None => return FablexStatus::ErrInvalidArg,
            }
        };
        if out_token.is_null() {
            return FablexStatus::ErrInvalidArg;
        }
        let mut req = LeaseRequest::new(mod_str, key_from(kind, actor_id, key))
            .side(ModSide::Native)
            .priority(priority)
            .tag(tag);
        req.intent = intent;
        let on_release = native_callback(
            mod_str.to_owned(),
            mod_id_c,
            ctx.interop_state.timings(),
            on_release,
            user_data,
        );
        match ctx.leases.acquire(req, on_release) {
            Ok(grant) => {
                // SAFETY: checked non-null above; the caller owns the slot.
                unsafe { *out_token = grant.token.0 };
                FablexStatus::Ok
            }
            Err(e) => status_for(&e),
        }
    })
}

pub(crate) unsafe extern "C" fn host_lease_release(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    token: u64,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { ctx_ref(host_ctx) }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if let Err(st) = ctx.interop_state.check_frame_thread() {
            return st;
        }
        let Ok(mod_str) = (unsafe { mod_id.as_str() }) else {
            return FablexStatus::ErrInvalidArg;
        };
        match ctx.leases.release(mod_str, LeaseToken(token)) {
            Ok(_) => FablexStatus::Ok,
            Err(e) => status_for(&e),
        }
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe extern "C" fn host_lease_check(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    kind: FablexStr,
    actor_id: u64,
    key: FablexStr,
    out_buf: *mut u8,
    buf_cap: usize,
    out_len: *mut usize,
) -> FablexStatus {
    catch_host_status(|| {
        let Some(ctx) = (unsafe { ctx_ref(host_ctx) }) else {
            return FablexStatus::ErrInvalidArg;
        };
        if let Err(st) = ctx.interop_state.check_frame_thread() {
            return st;
        }
        let (Ok(_caller), Ok(kind), Ok(key)) = (
            unsafe { mod_id.as_str() },
            unsafe { kind.as_str() },
            unsafe { key.as_str() },
        ) else {
            return FablexStatus::ErrInvalidArg;
        };
        match ctx.leases.check(&key_from(kind, actor_id, key)) {
            Some(info) => {
                let bytes = serde_json::to_vec(&info).unwrap_or_default();
                unsafe { copy_bytes_two_call(&bytes, out_buf, buf_cap, out_len) }
            }
            None => FablexStatus::ErrNotFound,
        }
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    use fablex_abi::{FablexStatus, FablexStr};
    use fablex_bridge_api::{
        CapabilitySet, LeaseKey, LeaseReleaseReason, LeaseRequest, LeaseService, ModSide,
        PersistentActorId,
    };
    use fablex_script::{EventBus, InteropRegistry};
    use fablex_sdk::CoSaveStore;

    use crate::native_loader::{NativeHostContext, NativePluginManager};

    /// Records paused actors (the mock backend lives behind the bridge's `mock` feature).
    #[derive(Default)]
    struct MockLeaseEffects(Mutex<std::collections::BTreeSet<u64>>);

    impl MockLeaseEffects {
        fn new() -> Self {
            Self::default()
        }
        fn is_ai_paused(&self, a: PersistentActorId) -> bool {
            self.0.lock().unwrap().contains(&a.0)
        }
    }

    impl fablex_bridge_api::LeaseEffects for MockLeaseEffects {
        fn set_ai_paused(&self, a: PersistentActorId, paused: bool) -> Result<(), String> {
            let mut s = self.0.lock().unwrap();
            if paused {
                s.insert(a.0);
            } else {
                s.remove(&a.0);
            }
            Ok(())
        }
        fn set_equipment_hidden(
            &self,
            _: PersistentActorId,
            _: &str,
            _: fablex_bridge_api::HideIntent,
            _: bool,
        ) -> Result<(), String> {
            Ok(())
        }
    }

    fn manager() -> (
        NativePluginManager,
        Arc<LeaseService>,
        Arc<MockLeaseEffects>,
    ) {
        let leases = Arc::new(LeaseService::new());
        let fx = Arc::new(MockLeaseEffects::new());
        leases.set_effects(Some(fx.clone()));
        leases.set_capabilities(&CapabilitySet::from_iter([
            fablex_bridge_api::CAPABILITY_LEASE_AI_PAUSE,
        ]));
        let mgr = NativePluginManager::new(NativeHostContext {
            event_bus: Arc::new(EventBus::new()),
            cosave: Arc::new(Mutex::new(CoSaveStore::new())),
            merged_configs: Arc::new(Mutex::new(Default::default())),
            domain_available: [false; 6],
            interop: Arc::new(InteropRegistry::new()),
            leases: Arc::clone(&leases),
            morphs: crate::native_morphs::test_morph_host(),
            pipelines: Arc::new(fablex_scene::PipelineRegistry::new()),
            overlay: Arc::default(),
            interop_state: crate::native_interop::NativeInteropState::default(),
            pipeline_state: crate::native_pipelines::NativePipelineState::default(),
            actuator: None,
        });
        (mgr, leases, fx)
    }

    fn s(v: &str) -> FablexStr {
        FablexStr::from_str(v)
    }

    static RELEASED: AtomicU64 = AtomicU64::new(0);
    static LAST_JSON: Mutex<String> = Mutex::new(String::new());

    unsafe extern "C" fn on_release(_ud: *mut c_void, token: u64, json: FablexStr) {
        RELEASED.store(token, Ordering::SeqCst);
        *LAST_JSON.lock().unwrap() = unsafe { json.as_str() }.unwrap().to_owned();
    }

    #[test]
    fn native_and_lua_side_share_leases_through_the_host_table() {
        let (mgr, leases, fx) = manager();
        let api = mgr.host_api_for_tests();
        let acquire = api.lease_acquire.expect("lease_acquire");
        let release = api.lease_release.expect("lease_release");
        let check = api.lease_check.expect("lease_check");

        let mut token = 0u64;
        let st = unsafe {
            acquire(
                api.host_ctx,
                s("nat_mod"),
                s("ai_pause"),
                42,
                s(""),
                1,
                s("talking"),
                s(""),
                Some(on_release),
                std::ptr::null_mut(),
                &mut token,
            )
        };
        assert_eq!(st, FablexStatus::Ok);
        assert!(fx.is_ai_paused(PersistentActorId(42)));

        // A Lua-side mod (same service) is refused, naming the native holder.
        let err = leases
            .acquire(
                LeaseRequest::new(
                    "lua_mod",
                    LeaseKey::new("ai_pause", Some(PersistentActorId(42)), None::<String>),
                ),
                None,
            )
            .unwrap_err();
        assert!(err.to_string().contains("'nat_mod' (talking)"), "{err}");

        // lease_check, two-call sizing.
        let mut len = 0usize;
        let st = unsafe {
            check(
                api.host_ctx,
                s("other"),
                s("ai_pause"),
                42,
                s(""),
                std::ptr::null_mut(),
                0,
                &mut len,
            )
        };
        assert_eq!(st, FablexStatus::ErrBufferTooSmall);
        let mut buf = vec![0u8; len];
        let st = unsafe {
            check(
                api.host_ctx,
                s("other"),
                s("ai_pause"),
                42,
                s(""),
                buf.as_mut_ptr(),
                buf.len(),
                &mut len,
            )
        };
        assert_eq!(st, FablexStatus::Ok);
        let v: serde_json::Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(v["holder"], "nat_mod");
        assert_eq!(v["tag"], "talking");

        // Unsupported effect kind (capability off).
        let mut t2 = 0u64;
        let st = unsafe {
            acquire(
                api.host_ctx,
                s("nat_mod"),
                s("equipment_hide"),
                42,
                s("helmet"),
                1,
                s(""),
                s("cosmetic"),
                None,
                std::ptr::null_mut(),
                &mut t2,
            )
        };
        assert_eq!(st, FablexStatus::ErrDomainUnavailable);

        // Save load: callback runs with the reason; effect undone.
        leases.release_all(LeaseReleaseReason::SaveLoad);
        assert_eq!(RELEASED.load(Ordering::SeqCst), token);
        assert!(LAST_JSON
            .lock()
            .unwrap()
            .contains("\"reason\":\"save_load\""));
        assert!(!fx.is_ai_paused(PersistentActorId(42)));
        let st = unsafe { release(api.host_ctx, s("nat_mod"), token) };
        assert_eq!(st, FablexStatus::ErrNotFound);
    }

    #[test]
    fn unloading_a_plugin_releases_its_leases_without_calling_it() {
        let (mgr, leases, fx) = manager();
        leases
            .acquire(
                LeaseRequest::new(
                    "gone_mod",
                    LeaseKey::new("ai_pause", Some(PersistentActorId(5)), None::<String>),
                )
                .side(ModSide::Native),
                Some(Box::new(|ev| {
                    assert_eq!(ev.reason, LeaseReleaseReason::Unload);
                })),
            )
            .unwrap();
        mgr.release_leases_for_tests("gone_mod");
        assert!(leases.all().is_empty());
        assert!(!fx.is_ai_paused(PersistentActorId(5)));
    }

    #[test]
    fn rust_sdk_lease_guard_round_trip() {
        use fablex_sdk::{HostApi, LeaseSpec, SdkError};
        let (mgr, leases, _fx) = manager();
        let raw: *const fablex_abi::FablexHostApi = mgr.host_api_for_tests();
        let a = unsafe { HostApi::from_raw(raw) }
            .unwrap()
            .with_mod_id("rust_a")
            .unwrap();
        let b = unsafe { HostApi::from_raw(raw) }
            .unwrap()
            .with_mod_id("rust_b")
            .unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen2 = Arc::clone(&seen);
        let guard = a
            .lease_acquire(
                &LeaseSpec::actor("actor_control", 77).tag("escort"),
                Some(move |ev: &fablex_sdk::LeaseEvent| {
                    seen2.lock().unwrap().push(ev.reason.clone());
                }),
            )
            .unwrap();
        match b.lease_acquire(
            &LeaseSpec::actor("actor_control", 77),
            None::<fn(&fablex_sdk::LeaseEvent)>,
        ) {
            Err(SdkError::LeaseHeld { holder, tag, .. }) => {
                assert_eq!((holder.as_str(), tag.as_str()), ("rust_a", "escort"));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            b.lease_holder("actor_control", 77, "").unwrap().unwrap()["holder"],
            "rust_a"
        );
        drop(guard);
        assert!(b.lease_holder("actor_control", 77, "").unwrap().is_none());

        // Involuntary release reaches the closure; the guard's drop afterwards is harmless.
        let guard = a
            .lease_acquire(
                &LeaseSpec::world("time_scale"),
                Some({
                    let seen = Arc::clone(&seen);
                    move |ev: &fablex_sdk::LeaseEvent| seen.lock().unwrap().push(ev.reason.clone())
                }),
            )
            .unwrap();
        leases.preempt_all("cutscene");
        assert_eq!(*seen.lock().unwrap(), vec!["takeover".to_owned()]);
        assert!(!guard.release().unwrap());

        // into_token keeps the lease past the guard.
        let token = a
            .lease_acquire(
                &LeaseSpec::world("camera"),
                None::<fn(&fablex_sdk::LeaseEvent)>,
            )
            .unwrap()
            .into_token();
        assert!(leases.get(fablex_bridge_api::LeaseToken(token)).is_some());
        assert!(a.lease_release(token).unwrap());
    }
}
