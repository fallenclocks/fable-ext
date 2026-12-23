//! The way back to the host from code that has no [`HostApi`](crate::HostApi) at hand: logs what
//! went wrong in a callback, and finishes on the frame thread what a guard could not do where it
//! was dropped.

use core::ffi::c_void;
use std::any::Any;
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Once};

use fablex_abi::{FablexFrameTaskFn, FablexHostApi, FablexLogLevel, FablexStatus, FablexStr};

type LogFn =
    unsafe extern "C" fn(*mut c_void, FablexStr, FablexLogLevel, FablexStr) -> FablexStatus;
type RunOnFrameThreadFn =
    unsafe extern "C" fn(*mut c_void, FablexStr, FablexFrameTaskFn, *mut c_void) -> FablexStatus;

/// The host functions that are safe to call from any thread, bound to one mod.
#[derive(Clone)]
pub(crate) struct HostLink {
    pub(crate) host_ctx: *mut c_void,
    pub(crate) mod_id: Arc<str>,
    log: Option<LogFn>,
    run_on_frame_thread: Option<RunOnFrameThreadFn>,
}

// SAFETY: `host_ctx` and the host functions stay valid until `on_unload` returns, and the host
// accepts `log` and `run_on_frame_thread` from any thread.
#[allow(unsafe_code)]
unsafe impl Send for HostLink {}
// SAFETY: as above; nothing here is changed after construction.
#[allow(unsafe_code)]
unsafe impl Sync for HostLink {}

impl HostLink {
    pub(crate) fn new(raw: &FablexHostApi, mod_id: &str) -> Self {
        Self {
            host_ctx: raw.host_ctx,
            mod_id: Arc::from(mod_id),
            log: raw.log,
            run_on_frame_thread: raw.run_on_frame_thread,
        }
    }

    #[allow(unsafe_code)]
    pub(crate) fn log_error(&self, message: &str) {
        if let Some(log) = self.log {
            // SAFETY: a host function from a validated table; both strings live for the call.
            let _ = unsafe {
                log(
                    self.host_ctx,
                    FablexStr::from_str(&self.mod_id),
                    FablexLogLevel::Error,
                    FablexStr::from_str(message),
                )
            };
        }
    }

    /// Runs `task` once on the frame thread, on the next frame.
    ///
    /// # Errors
    /// The host's refusal (`None` when this host has no such function). `task` is dropped then.
    #[allow(unsafe_code)]
    pub(crate) fn run_on_frame_thread(
        &self,
        task: Box<dyn FnOnce() + Send>,
    ) -> Result<(), Option<FablexStatus>> {
        let run = self.run_on_frame_thread.ok_or(None)?;
        let raw = Box::into_raw(Box::new(FrameTask {
            link: self.clone(),
            task,
        }));
        // SAFETY: the host owns `raw` until `frame_task_trampoline` runs.
        let status = unsafe {
            run(
                self.host_ctx,
                FablexStr::from_str(&self.mod_id),
                Some(frame_task_trampoline),
                raw.cast::<c_void>(),
            )
        };
        if status.is_ok() {
            return Ok(());
        }
        // SAFETY: the host refused the task, so it never calls the trampoline with `raw`.
        drop(unsafe { Box::from_raw(raw) });
        Err(Some(status))
    }

    /// Runs `release` now or, when the host refuses it because this is not the frame thread, on
    /// the next frame.
    pub(crate) fn release_on_frame_thread(
        &self,
        release: impl Fn(&HostLink) -> FablexStatus + Send + 'static,
    ) {
        if release(self) == FablexStatus::ErrConflict {
            let link = self.clone();
            let _ = self.run_on_frame_thread(Box::new(move || {
                let _ = release(&link);
            }));
        }
    }
}

struct FrameTask {
    link: HostLink,
    task: Box<dyn FnOnce() + Send>,
}

/// Panics in frame tasks so far. A task runs once, so this cannot be counted per task.
static FRAME_TASK_FAULTS: AtomicU32 = AtomicU32::new(0);

#[allow(unsafe_code)]
unsafe extern "C" fn frame_task_trampoline(user_data: *mut c_void) {
    if user_data.is_null() || !user_data.cast::<FrameTask>().is_aligned() {
        return;
    }
    // SAFETY: `user_data` is the box from `HostLink::run_on_frame_thread`, and the host runs each
    // task at most once.
    let FrameTask { link, task } = *unsafe { Box::from_raw(user_data.cast::<FrameTask>()) };
    if let Err(panic) = catch_unwind(AssertUnwindSafe(task)) {
        report_fault(
            &link,
            &FRAME_TASK_FAULTS,
            "a task for the frame thread",
            &format!("panicked: {}", panic_text(&*panic)),
        );
    }
}

/// One registered callback: where it came from, and how often it has failed.
pub(crate) struct CallbackSite {
    link: HostLink,
    what: String,
    faults: AtomicU32,
}

impl CallbackSite {
    /// `what` names the callback in the log, for example `the handler for event 'a.b'`.
    pub(crate) fn new(link: HostLink, what: String) -> Self {
        Self {
            link,
            what,
            faults: AtomicU32::new(0),
        }
    }

    /// Runs `f`. A panic is logged under the mod's name and returned as `None`, so it never
    /// unwinds into the host.
    pub(crate) fn run<R>(&self, f: impl FnOnce() -> R) -> Option<R> {
        match catch_unwind(AssertUnwindSafe(f)) {
            Ok(value) => Some(value),
            Err(panic) => {
                report_fault(
                    &self.link,
                    &self.faults,
                    &self.what,
                    &format!("panicked: {}", panic_text(&*panic)),
                );
                None
            }
        }
    }
}

/// Logs the first failures of a callback, then ever fewer: it may fail on every frame.
fn report_fault(link: &HostLink, faults: &AtomicU32, what: &str, problem: &str) {
    let count = faults.fetch_add(1, Ordering::Relaxed).saturating_add(1);
    if count < 4 {
        link.log_error(&format!("{what} {problem}"));
    } else if count.is_power_of_two() {
        link.log_error(&format!("{what} {problem} ({count} times so far)"));
    }
}

thread_local! {
    /// Message and place of this thread's latest panic, kept by [`remember_panics`].
    static LAST_PANIC: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Keeps the place of each panic for [`panic_text`]: the caught value holds only the message,
/// and the standard message goes to stderr, which a game does not show.
pub(crate) fn remember_panics() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let text = match info.location() {
                Some(at) => format!(
                    "{} ({}:{}:{})",
                    message_of(info.payload()),
                    at.file(),
                    at.line(),
                    at.column()
                ),
                None => message_of(info.payload()).to_owned(),
            };
            let _ = LAST_PANIC.try_with(|last| *last.borrow_mut() = Some(text));
            previous(info);
        }));
    });
}

fn message_of(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("no message")
}

/// The message of a caught panic, with its place in the source when [`remember_panics`] saw it.
pub(crate) fn panic_text(payload: &(dyn Any + Send)) -> String {
    LAST_PANIC
        .try_with(|last| last.borrow_mut().take())
        .ok()
        .flatten()
        .unwrap_or_else(|| message_of(payload).to_owned())
}
