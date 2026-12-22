//! The self-test case `lua.hook_threads`: calls a hooked game function from a second thread.
//!
//! The test mod [`LUA_CALL_MOD_ID`] hooks a function of the EXE that only returns 1. Its hook
//! answers 77 to a call with [`MARK`]. The details also say how often the game itself called the
//! function meanwhile, and from how many threads.

use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use fablex_addrlib::{Addressing, HookArgValue};
use fablex_script::ScriptHost;

use crate::selftest::{
    mark_started, runtime_result, waits_for, Status, LUA_CALL_MOD_ID, RUNNER_MOD_ID,
    STANDIN_CALL_ID,
};

const CASE: &str = "lua.hook_threads";
/// First argument of a test call. The mod's script has the same number.
const MARK: i64 = 48879;
const HOOKED_RESULT: i64 = 77;
/// Frames in which to watch the game's own calls. The mod keeps its hook for 120.
const WATCH_FRAMES: u64 = 90;
/// The mod's hook is skipped while other Lua code runs, so one call proves nothing.
const TRIES: usize = 50;

struct Run {
    since: u64,
    result: mpsc::Receiver<Result<String, String>>,
}

static RUN: Mutex<Option<Run>> = Mutex::new(None);

/// One self-test tick for this case.
pub fn selftest_step(addressing: Option<Arc<dyn Addressing>>, host: &ScriptHost, frame: u64) {
    if !waits_for(CASE) {
        return;
    }
    let mut run = RUN.lock().unwrap_or_else(|e| e.into_inner());
    let Some(running) = run.as_ref() else {
        let Some(addressing) = addressing else {
            runtime_result(CASE, Status::Fail, "no address library", frame);
            return;
        };
        mark_started(CASE, frame);
        *run = Some(Run {
            since: frame,
            result: call_from_new_thread(addressing),
        });
        return;
    };
    if frame.saturating_sub(running.since) < WATCH_FRAMES {
        return;
    }
    // Never wait here: the other thread may be waiting for this one. The case times out if it
    // hangs.
    let result = match running.result.try_recv() {
        Ok(result) => result,
        Err(mpsc::TryRecvError::Empty) => return,
        Err(mpsc::TryRecvError::Disconnected) => Err("the second thread ended early".to_owned()),
    };
    *run = None;
    let (status, detail) = match result {
        Ok(detail) => (Status::Pass, detail),
        Err(detail) => (Status::Fail, detail),
    };
    let detail = format!("{detail}; {}", describe_calls(host));
    runtime_result(CASE, status, &detail, frame);
}

fn call_from_new_thread(addressing: Arc<dyn Addressing>) -> mpsc::Receiver<Result<String, String>> {
    let (send, result) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("fablex-selftest-hooks".to_owned())
        .spawn(move || {
            let _ = send.send(call_until_hooked(&*addressing));
        });
    if let Err(e) = spawned {
        // The sender is gone with the closure, so the case fails on its own.
        tracing::warn!(error = %e, "self-test thread not started");
    }
    result
}

fn call_until_hooked(addressing: &dyn Addressing) -> Result<String, String> {
    let args = [MARK, 0, 0, 0].map(HookArgValue::Int);
    for attempt in 1..=TRIES {
        match addressing.call_function(RUNNER_MOD_ID, STANDIN_CALL_ID, &args)? {
            HookArgValue::Int(HOOKED_RESULT) => {
                return Ok(format!(
                    "the second thread got the hook's result on try {attempt}"
                ))
            }
            HookArgValue::Int(1) => std::thread::sleep(Duration::from_millis(10)),
            other => return Err(format!("expected {HOOKED_RESULT}, got {other:?}")),
        }
    }
    Err(format!(
        "the hook never ran in {TRIES} calls from a second thread"
    ))
}

/// Counts of all calls, the test's own included.
fn describe_calls(host: &ScriptHost) -> String {
    host.hook_call_stats()
        .into_iter()
        .find(|s| s.mod_id == LUA_CALL_MOD_ID && s.id == STANDIN_CALL_ID)
        .map_or_else(
            || "no call was counted".to_owned(),
            |s| {
                format!(
                    "{} calls in all, {} of them outside the frame thread, {} thread(s), {} skipped",
                    s.calls, s.other_thread_calls, s.threads, s.skipped
                )
            },
        )
}
