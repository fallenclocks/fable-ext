//! Host functions for morph channels (`morph_set`, `morph_get`, `morph_value`,
//! `morph_clear`), appended to [`FablexHostApi`](fablex_abi::FablexHostApi). Native and Lua mods
//! share one [`MorphHost`](fablex_script::MorphHost), so their values on a channel compose.

#![allow(unsafe_code)]

use std::ffi::c_void;

use fablex_abi::{
    FablexStatus, FablexStr, FABLEX_MORPH_APPLIED, FABLEX_MORPH_LINEAR,
    FABLEX_MORPH_NOT_APPLIED_YET, FABLEX_MORPH_NO_SAVE, FABLEX_MORPH_PENDING,
};
use fablex_bridge_api::PersistentActorId;
use fablex_script::{MorphCurve, MorphError, MorphStatus, MorphWrite};

use crate::native_loader::{catch_host_status, NativeHostContext};

unsafe fn ctx_ref<'a>(raw: *mut c_void) -> Option<&'a NativeHostContext> {
    if raw.is_null() {
        return None;
    }
    // SAFETY: `host_ctx` points to the boxed `NativeHostContext` owned by the plugin manager.
    Some(unsafe { &*raw.cast::<NativeHostContext>() })
}

fn status_for(err: &MorphError) -> FablexStatus {
    match err {
        MorphError::UnknownChannel(_) => FablexStatus::ErrNotFound,
        MorphError::Invalid(_) => FablexStatus::ErrInvalidArg,
        MorphError::Excluded { .. } => FablexStatus::ErrPermissionDenied,
        MorphError::Save(_) => FablexStatus::ErrQuotaExceeded,
    }
}

/// Reads `(ctx, mod_id, actor, channel)` or returns `ErrInvalidArg` / `ErrConflict`.
unsafe fn args<'a>(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    actor_id: u64,
    channel: FablexStr,
) -> Result<(&'a NativeHostContext, String, PersistentActorId, String), FablexStatus> {
    let ctx = unsafe { ctx_ref(host_ctx) }.ok_or(FablexStatus::ErrInvalidArg)?;
    ctx.interop_state.check_frame_thread()?;
    let (Ok(m), Ok(c)) = (unsafe { mod_id.as_str() }, unsafe { channel.as_str() }) else {
        return Err(FablexStatus::ErrInvalidArg);
    };
    let id = PersistentActorId(actor_id);
    if m.is_empty() || !id.is_valid() {
        return Err(FablexStatus::ErrInvalidArg);
    }
    Ok((ctx, m.to_owned(), id, c.to_owned()))
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe extern "C" fn host_morph_set(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    actor_id: u64,
    channel: FablexStr,
    value: f32,
    over_seconds: f32,
    flags: u32,
    out_status: *mut u32,
) -> FablexStatus {
    catch_host_status(|| {
        let (ctx, m, id, c) = match unsafe { args(host_ctx, mod_id, actor_id, channel) } {
            Ok(v) => v,
            Err(s) => return s,
        };
        if let Err(s) = ctx.interop_state.check_may_change() {
            return s;
        }
        if flags & !(FABLEX_MORPH_LINEAR | FABLEX_MORPH_NO_SAVE) != 0 {
            return FablexStatus::ErrInvalidArg;
        }
        let w = MorphWrite {
            value,
            over: over_seconds,
            curve: if flags & FABLEX_MORPH_LINEAR != 0 {
                MorphCurve::Linear
            } else {
                MorphCurve::Smooth
            },
            save: flags & FABLEX_MORPH_NO_SAVE == 0,
        };
        if w.save && ctx.interop_state.save_disabled(&m) {
            if w.validate().is_err() {
                return FablexStatus::ErrInvalidArg;
            }
            if ctx.morphs.registry().get(&c).is_none() {
                return FablexStatus::ErrNotFound;
            }
            return FablexStatus::ErrPermissionDenied;
        }
        match ctx.morphs.set(&m, id, &c, w) {
            Ok(status) => {
                if !out_status.is_null() {
                    let raw = match status {
                        MorphStatus::Applied => FABLEX_MORPH_APPLIED,
                        MorphStatus::Pending => FABLEX_MORPH_PENDING,
                        MorphStatus::NotAppliedYet => FABLEX_MORPH_NOT_APPLIED_YET,
                    };
                    // SAFETY: checked non-null; the caller owns the slot.
                    unsafe { *out_status = raw };
                }
                FablexStatus::Ok
            }
            Err(e) => status_for(&e),
        }
    })
}

pub(crate) unsafe extern "C" fn host_morph_get(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    actor_id: u64,
    channel: FablexStr,
    out_value: *mut f32,
) -> FablexStatus {
    catch_host_status(|| {
        let (ctx, m, id, c) = match unsafe { args(host_ctx, mod_id, actor_id, channel) } {
            Ok(v) => v,
            Err(s) => return s,
        };
        if out_value.is_null() {
            return FablexStatus::ErrInvalidArg;
        }
        match ctx.morphs.get(&m, id, &c) {
            Ok(Some(v)) => {
                // SAFETY: checked non-null.
                unsafe { *out_value = v };
                FablexStatus::Ok
            }
            Ok(None) => FablexStatus::ErrNotFound,
            Err(e) => status_for(&e),
        }
    })
}

pub(crate) unsafe extern "C" fn host_morph_value(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    actor_id: u64,
    channel: FablexStr,
    out_value: *mut f32,
) -> FablexStatus {
    catch_host_status(|| {
        let (ctx, _, id, c) = match unsafe { args(host_ctx, mod_id, actor_id, channel) } {
            Ok(v) => v,
            Err(s) => return s,
        };
        if out_value.is_null() {
            return FablexStatus::ErrInvalidArg;
        }
        match ctx.morphs.value(id, &c) {
            Ok(v) => {
                // SAFETY: checked non-null.
                unsafe { *out_value = v };
                FablexStatus::Ok
            }
            Err(e) => status_for(&e),
        }
    })
}

pub(crate) unsafe extern "C" fn host_morph_clear(
    host_ctx: *mut c_void,
    mod_id: FablexStr,
    actor_id: u64,
    channel: FablexStr,
) -> FablexStatus {
    catch_host_status(|| {
        let (ctx, m, id, c) = match unsafe { args(host_ctx, mod_id, actor_id, channel) } {
            Ok(v) => v,
            Err(s) => return s,
        };
        if let Err(s) = ctx.interop_state.check_may_change() {
            return s;
        }
        let channel = (!c.is_empty()).then_some(c.as_str());
        if ctx.interop_state.save_disabled(&m) {
            if channel.is_some_and(|c| ctx.morphs.registry().get(c).is_none()) {
                return FablexStatus::ErrNotFound;
            }
            return FablexStatus::ErrPermissionDenied;
        }
        match ctx.morphs.clear(&m, id, channel) {
            Ok(true) => FablexStatus::Ok,
            Ok(false) => FablexStatus::ErrNotFound,
            Err(e) => status_for(&e),
        }
    })
}

/// A morph host with no channels and no actors, for plugin manager tests.
#[cfg(test)]
pub(crate) fn test_morph_host() -> std::sync::Arc<fablex_script::MorphHost> {
    use std::sync::Arc;
    Arc::new(fablex_script::MorphHost::new(
        Arc::new(fablex_bridge_api::MockEngineBridge::new()),
        Arc::new(std::sync::Mutex::new(fablex_sdk::CoSaveStore::new())),
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use fablex_abi::FablexStr;
    use fablex_bridge_api::{EngineBridge, MockActorSpec, MockEngineBridge};
    use fablex_script::{EventBus, InteropRegistry, MorphHost};
    use fablex_sdk::CoSaveStore;

    use super::*;
    use crate::native_loader::NativePluginManager;

    fn s(v: &str) -> FablexStr {
        FablexStr::from_str(v)
    }

    #[test]
    fn native_writes_compose_with_other_mods_and_report_status() {
        let bridge = Arc::new(
            MockEngineBridge::new()
                .with_all_mock_domains()
                .with_mock_actors(),
        );
        let cosave = Arc::new(Mutex::new(CoSaveStore::new()));
        let morphs = Arc::new(MorphHost::new(
            Arc::clone(&bridge) as Arc<dyn EngineBridge>,
            Arc::clone(&cosave),
        ));
        morphs.load_channels_for_tests(&[("shapes:muscle", 0.0, 1.0)], &["luamod", "native"]);
        let h = bridge
            .mock_actors()
            .unwrap()
            .spawn(MockActorSpec::template("hero").with_id(42));
        let mgr = NativePluginManager::new(NativeHostContext {
            event_bus: Arc::new(EventBus::new()),
            cosave: Arc::clone(&cosave),
            merged_configs: Arc::new(Mutex::new(Default::default())),
            domain_available: [false; 6],
            interop: Arc::new(InteropRegistry::new()),
            leases: Arc::new(fablex_bridge_api::LeaseService::new()),
            morphs: Arc::clone(&morphs),
            pipelines: Arc::new(fablex_scene::PipelineRegistry::new()),
            overlay: Arc::default(),
            interop_state: crate::native_interop::NativeInteropState::default(),
            pipeline_state: crate::native_pipelines::NativePipelineState::default(),
            actuator: None,
        });
        let api = mgr.host_api_for_tests();
        let set = api.morph_set.expect("morph_set");
        let get = api.morph_get.expect("morph_get");
        let value = api.morph_value.expect("morph_value");
        let clear = api.morph_clear.expect("morph_clear");

        // A Lua mod's value, written through the same host.
        morphs
            .set(
                "luamod",
                PersistentActorId(42),
                "shapes:muscle",
                MorphWrite::instant(0.25),
            )
            .unwrap();
        let mut status = 99u32;
        let st = unsafe {
            set(
                api.host_ctx,
                s("native"),
                42,
                s("shapes:muscle"),
                0.5,
                0.0,
                0,
                &mut status,
            )
        };
        assert_eq!(st, FablexStatus::Ok);
        assert_eq!(status, FABLEX_MORPH_APPLIED);
        let mut v = 0f32;
        assert_eq!(
            unsafe { get(api.host_ctx, s("native"), 42, s("shapes:muscle"), &mut v) },
            FablexStatus::Ok
        );
        assert_eq!(v, 0.5);
        assert_eq!(
            unsafe { value(api.host_ctx, s("native"), 42, s("shapes:muscle"), &mut v) },
            FablexStatus::Ok
        );
        assert!((v - 0.75).abs() < 1e-6);
        morphs.tick(0.016);
        assert!(
            (bridge.mock_actors().unwrap().morph_weights(h)["shapes:muscle"] - 0.75).abs() < 1e-6
        );

        // Unknown channel, bad flags, unloaded actor, clear.
        assert_eq!(
            unsafe {
                set(
                    api.host_ctx,
                    s("native"),
                    42,
                    s("x:y"),
                    1.0,
                    0.0,
                    0,
                    &mut status,
                )
            },
            FablexStatus::ErrNotFound
        );
        assert_eq!(
            unsafe {
                set(
                    api.host_ctx,
                    s("native"),
                    42,
                    s("shapes:muscle"),
                    1.0,
                    0.0,
                    64,
                    &mut status,
                )
            },
            FablexStatus::ErrInvalidArg
        );
        assert_eq!(
            unsafe {
                set(
                    api.host_ctx,
                    s("native"),
                    7,
                    s("shapes:muscle"),
                    1.0,
                    5.0,
                    FABLEX_MORPH_LINEAR | FABLEX_MORPH_NO_SAVE,
                    &mut status,
                )
            },
            FablexStatus::Ok
        );
        assert_eq!(status, FABLEX_MORPH_PENDING);
        assert_eq!(
            unsafe { clear(api.host_ctx, s("native"), 42, s("")) },
            FablexStatus::Ok
        );
        assert_eq!(
            unsafe { clear(api.host_ctx, s("native"), 42, s("")) },
            FablexStatus::ErrNotFound
        );
        assert_eq!(
            unsafe { get(api.host_ctx, s("native"), 42, s("shapes:muscle"), &mut v) },
            FablexStatus::ErrNotFound
        );
    }
}
