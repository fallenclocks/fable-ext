//! What happens when a plugin's own code goes wrong: errors and panics reach the log, a panic does
//! not end the plugin, and a guard dropped in an awkward place neither leaks nor frees a callback
//! that the host can still call.

#![allow(unsafe_code)]

use core::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

use fablex_abi::{
    FablexBytes, FablexCallbackHandle, FablexEventCallbackFn, FablexFrameTaskFn, FablexHostApi,
    FablexLeaseReleasedFn, FablexLogLevel, FablexPluginVTable, FablexStatus, FablexStr,
};
use fablex_sdk::{FablexPlugin, HostApi, LeaseGuard, LeaseSpec, SdkError};

#[derive(Clone, Copy)]
struct Callback<F>(F, *mut c_void);
// SAFETY: the test host calls it on its own thread only.
unsafe impl<F> Send for Callback<F> {}

/// A host with one lease and one subscription slot, bound to the thread that made it.
struct TestHost {
    frame_thread: ThreadId,
    logs: Mutex<Vec<String>>,
    lease: Mutex<Option<Callback<FablexLeaseReleasedFn>>>,
    subscription: Mutex<Option<Callback<FablexEventCallbackFn>>>,
    tasks: Mutex<Vec<Callback<FablexFrameTaskFn>>>,
}

impl TestHost {
    fn new() -> Box<Self> {
        Box::new(Self {
            frame_thread: std::thread::current().id(),
            logs: Mutex::default(),
            lease: Mutex::default(),
            subscription: Mutex::default(),
            tasks: Mutex::default(),
        })
    }

    fn api(&self) -> FablexHostApi {
        FablexHostApi {
            struct_size: size_of::<FablexHostApi>() as u32,
            host_ctx: (self as *const Self).cast_mut().cast(),
            log: Some(log),
            emit_event: Some(emit_event),
            subscribe_event: Some(subscribe_event),
            unsubscribe_event: Some(unsubscribe_event),
            cosave_get: Some(cosave_get),
            cosave_set: Some(cosave_set),
            cosave_delete: Some(cosave_delete),
            get_config_toml: Some(get_config_toml),
            query_domain: Some(query_domain),
            lease_acquire: Some(lease_acquire),
            lease_release: Some(lease_release),
            run_on_frame_thread: Some(run_on_frame_thread),
            ..FablexHostApi::empty()
        }
    }

    /// Another mod takes the lease: the holder's `on_release` runs, and the lease is gone.
    fn take_lease_over(&self) {
        let held = self.lease.lock().unwrap().take();
        if let Some(Callback(Some(f), ctx)) = held {
            let event = r#"{"reason":"preempted"}"#;
            unsafe { f(ctx, 1, FablexStr::from_str(event)) };
        }
    }

    fn next_frame(&self) {
        let tasks = std::mem::take(&mut *self.tasks.lock().unwrap());
        for Callback(f, ctx) in tasks {
            unsafe { f.unwrap()(ctx) };
        }
    }

    fn logs(&self) -> Vec<String> {
        std::mem::take(&mut *self.logs.lock().unwrap())
    }
}

unsafe fn host<'a>(ctx: *mut c_void) -> &'a TestHost {
    unsafe { &*ctx.cast() }
}

/// The host, or the refusal that the real one gives off the frame thread.
unsafe fn host_on_frame_thread<'a>(ctx: *mut c_void) -> Result<&'a TestHost, FablexStatus> {
    let host = unsafe { host(ctx) };
    if std::thread::current().id() == host.frame_thread {
        Ok(host)
    } else {
        Err(FablexStatus::ErrConflict)
    }
}

unsafe extern "C" fn log(
    ctx: *mut c_void,
    mod_id: FablexStr,
    _level: FablexLogLevel,
    text: FablexStr,
) -> FablexStatus {
    let line = unsafe { format!("{}: {}", mod_id.as_str().unwrap(), text.as_str().unwrap()) };
    unsafe { host(ctx) }.logs.lock().unwrap().push(line);
    FablexStatus::Ok
}

unsafe extern "C" fn emit_event(
    _: *mut c_void,
    _: FablexStr,
    _: FablexStr,
    _: FablexStr,
) -> FablexStatus {
    FablexStatus::Ok
}

unsafe extern "C" fn subscribe_event(
    ctx: *mut c_void,
    _: FablexStr,
    _: FablexStr,
    callback: FablexEventCallbackFn,
    user_data: *mut c_void,
    out: *mut FablexCallbackHandle,
) -> FablexStatus {
    *unsafe { host(ctx) }.subscription.lock().unwrap() = Some(Callback(callback, user_data));
    unsafe { *out = FablexCallbackHandle(1) };
    FablexStatus::Ok
}

unsafe extern "C" fn unsubscribe_event(
    ctx: *mut c_void,
    _: FablexStr,
    _: FablexCallbackHandle,
) -> FablexStatus {
    match unsafe { host_on_frame_thread(ctx) } {
        Ok(host) => {
            *host.subscription.lock().unwrap() = None;
            FablexStatus::Ok
        }
        Err(status) => status,
    }
}

unsafe extern "C" fn lease_acquire(
    ctx: *mut c_void,
    _mod_id: FablexStr,
    _kind: FablexStr,
    _actor: u64,
    _key: FablexStr,
    _priority: u32,
    _tag: FablexStr,
    _intent: FablexStr,
    on_release: FablexLeaseReleasedFn,
    user_data: *mut c_void,
    out: *mut u64,
) -> FablexStatus {
    *unsafe { host(ctx) }.lease.lock().unwrap() = Some(Callback(on_release, user_data));
    unsafe { *out = 1 };
    FablexStatus::Ok
}

unsafe extern "C" fn lease_release(ctx: *mut c_void, _: FablexStr, _: u64) -> FablexStatus {
    match unsafe { host_on_frame_thread(ctx) } {
        Ok(host) => match host.lease.lock().unwrap().take() {
            Some(_) => FablexStatus::Ok,
            None => FablexStatus::ErrNotFound,
        },
        Err(status) => status,
    }
}

unsafe extern "C" fn run_on_frame_thread(
    ctx: *mut c_void,
    _: FablexStr,
    callback: FablexFrameTaskFn,
    user_data: *mut c_void,
) -> FablexStatus {
    let tasks = &unsafe { host(ctx) }.tasks;
    tasks.lock().unwrap().push(Callback(callback, user_data));
    FablexStatus::Ok
}

unsafe extern "C" fn cosave_get(
    _: *mut c_void,
    _: FablexStr,
    _: FablexStr,
    _: *mut u8,
    _: usize,
    _: *mut usize,
) -> FablexStatus {
    FablexStatus::ErrNotFound
}

unsafe extern "C" fn cosave_set(
    _: *mut c_void,
    _: FablexStr,
    _: FablexStr,
    _: FablexBytes,
) -> FablexStatus {
    FablexStatus::Ok
}

unsafe extern "C" fn cosave_delete(_: *mut c_void, _: FablexStr, _: FablexStr) -> FablexStatus {
    FablexStatus::Ok
}

unsafe extern "C" fn get_config_toml(
    _: *mut c_void,
    _: FablexStr,
    _: *mut u8,
    _: usize,
    _: *mut usize,
) -> FablexStatus {
    FablexStatus::ErrNotFound
}

unsafe extern "C" fn query_domain(_: *mut c_void, _: u32, _: u32) -> *const c_void {
    core::ptr::null()
}

/// Sets its flag when it is dropped, to show when a closure that owns it is freed.
struct Freed(Arc<AtomicBool>);

impl Drop for Freed {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[derive(Default)]
struct Shaky {
    ticks: Arc<AtomicUsize>,
}

impl FablexPlugin for Shaky {
    fn mod_id(&self) -> &str {
        "shaky"
    }

    fn on_world_ready(&mut self) -> Result<(), SdkError> {
        Err(SdkError::InvalidArgument {
            context: "shaky",
            detail: "no world map".to_owned(),
        })
    }

    fn on_tick(&mut self, _dt: f32) -> Result<(), SdkError> {
        assert!(self.ticks.fetch_add(1, Ordering::SeqCst) != 0, "bad map");
        Ok(())
    }
}

#[test]
fn a_panic_costs_one_callback_and_its_text_is_logged() {
    let host = TestHost::new();
    let api = host.api();
    let ticks = Arc::new(AtomicUsize::new(0));
    let plugin = Shaky {
        ticks: Arc::clone(&ticks),
    };
    let mut table = FablexPluginVTable::empty();
    let entered =
        unsafe { fablex_sdk::__private::plugin_entry_impl(&api, &mut table, move || plugin) };
    assert_eq!(entered, FablexStatus::Ok);

    let tick = || unsafe { table.on_tick.unwrap()(table.plugin_ctx, 0.016) };
    assert_eq!(tick(), FablexStatus::ErrInternal);
    let logs = host.logs();
    assert_eq!(logs.len(), 1, "{logs:?}");
    assert!(
        logs[0].starts_with("shaky: on_tick panicked: bad map (") && logs[0].contains(".rs:"),
        "{logs:?}"
    );

    assert_eq!(tick(), FablexStatus::Ok, "the plugin keeps running");
    assert_eq!(ticks.load(Ordering::SeqCst), 2);

    let ready = unsafe { table.on_world_ready.unwrap()(table.plugin_ctx) };
    assert!(ready.is_err());
    let logs = host.logs();
    assert!(
        logs.len() == 1
            && logs[0].starts_with("shaky: on_world_ready failed: ")
            && logs[0].contains("no world map"),
        "{logs:?}"
    );
    unsafe { table.on_unload.unwrap()(table.plugin_ctx) };
}

#[test]
fn a_panic_in_an_event_handler_or_frame_task_is_logged() {
    let host = TestHost::new();
    let api = host.api();
    let sdk = unsafe { HostApi::from_raw_for_mod(&api, "shaky") }.unwrap();

    sdk.subscribe_event("quest.done", |_, _| panic!("no such quest"))
        .unwrap();
    let callback = host.subscription.lock().unwrap().unwrap();
    for _ in 0..20 {
        let (topic, json) = (FablexStr::from_str("quest.done"), FablexStr::from_str("{}"));
        unsafe { callback.0.unwrap()(callback.1, topic, json) };
    }
    let logs = host.logs();
    assert!(
        logs[0].starts_with("shaky: the handler for event 'quest.done' panicked: no such quest ("),
        "{logs:?}"
    );
    assert_eq!(logs.len(), 6, "1, 2, 3, 4, 8 and 16: {logs:?}");
    assert!(logs[5].ends_with("(16 times so far)"), "{logs:?}");

    sdk.run_on_frame_thread(|| panic!("late")).unwrap();
    host.next_frame();
    let logs = host.logs();
    assert!(
        logs.len() == 1 && logs[0].contains("a task for the frame thread panicked: late"),
        "{logs:?}"
    );
}

#[test]
fn a_guard_dropped_on_another_thread_ends_on_the_next_frame() {
    let host = TestHost::new();
    let api = host.api();
    let sdk = unsafe { HostApi::from_raw_for_mod(&api, "shaky") }.unwrap();
    let freed = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(AtomicUsize::new(0));
    let acquire = || {
        let (owned, calls) = (Freed(Arc::clone(&freed)), Arc::clone(&calls));
        sdk.lease_acquire(
            &LeaseSpec::world("camera"),
            Some(move |_: &fablex_sdk::LeaseEvent| {
                let _ = &owned;
                calls.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .unwrap()
    };

    let guard = acquire();
    std::thread::scope(|s| {
        s.spawn(move || drop(guard));
    });
    assert!(host.lease.lock().unwrap().is_some(), "refused off-thread");
    assert!(
        !freed.load(Ordering::SeqCst),
        "the host can still call the closure"
    );
    host.next_frame();
    assert!(host.lease.lock().unwrap().is_none());
    assert!(freed.load(Ordering::SeqCst));

    // Another mod takes the lease before that frame comes: the callback must still be there.
    freed.store(false, Ordering::SeqCst);
    let guard = acquire();
    let refused = std::thread::scope(|s| s.spawn(move || guard.release()).join().unwrap());
    assert!(matches!(
        refused,
        Err(SdkError::HostStatus {
            status: FablexStatus::ErrConflict,
            ..
        })
    ));
    host.take_lease_over();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    host.next_frame();
    assert!(freed.load(Ordering::SeqCst));

    let subscription = sdk.subscribe_event_scoped("quest.done", |_, _| {}).unwrap();
    std::thread::scope(|s| {
        s.spawn(move || drop(subscription));
    });
    assert!(host.subscription.lock().unwrap().is_some());
    host.next_frame();
    assert!(host.subscription.lock().unwrap().is_none());
}

#[test]
fn a_lease_guard_dropped_inside_its_own_callback_frees_it_afterwards() {
    let host = TestHost::new();
    let api = host.api();
    let sdk = unsafe { HostApi::from_raw_for_mod(&api, "shaky") }.unwrap();
    let freed = Arc::new(AtomicBool::new(false));
    let freed_while_running = Arc::new(AtomicBool::new(true));
    let slot: Arc<Mutex<Option<LeaseGuard>>> = Arc::default();
    let on_release = {
        let owned = Freed(Arc::clone(&freed));
        let (seen, slot) = (Arc::clone(&freed_while_running), Arc::clone(&slot));
        move |_: &fablex_sdk::LeaseEvent| {
            slot.lock().unwrap().take();
            seen.store(owned.0.load(Ordering::SeqCst), Ordering::SeqCst);
        }
    };
    let guard = sdk
        .lease_acquire(&LeaseSpec::world("camera"), Some(on_release))
        .unwrap();
    *slot.lock().unwrap() = Some(guard);

    host.take_lease_over();
    assert!(!freed_while_running.load(Ordering::SeqCst));
    assert!(freed.load(Ordering::SeqCst));
}
