//! Buffered background writer, boot-time rotation, size cap, and `tracing` layer for
//! `FableExtMods/_runtime/logs/fablex.jsonl` and its plain-text mirror `fablex.log` (`#268`).
//!
//! Keeps all log I/O off the game's render thread using a bounded `sync_channel`. When the
//! queue fills up under a logging storm, lines are dropped and counted, and a single summary
//! line (`FX-W090`) is written as soon as space opens.

use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::Value;
use tracing::field::{Field, Visit};
use tracing::Subscriber;
use tracing_subscriber::layer::Context;
use tracing_subscriber::Layer;

/// Active structured log file name inside `_runtime/logs/`.
pub const CURRENT_LOG_FILE: &str = "fablex.jsonl";

/// Rotated previous session's structured log file inside `_runtime/logs/`.
pub const PREVIOUS_LOG_FILE: &str = "fablex.prev.jsonl";

/// Active human-readable plain-text log mirror inside `_runtime/logs/`.
pub const CURRENT_TEXT_LOG_FILE: &str = "fablex.log";

/// Rotated previous session's plain-text log mirror inside `_runtime/logs/`.
pub const PREVIOUS_TEXT_LOG_FILE: &str = "fablex.prev.log";

/// Default bounded channel capacity for non-blocking render-thread log enqueueing.
pub const DEFAULT_QUEUE_CAPACITY: usize = 4_096;

/// Default per-session `fablex.jsonl` / `fablex.log` byte limit (16 MiB each).
pub const DEFAULT_MAX_LOG_BYTES: u64 = 16 * 1024 * 1024;

/// Maximum time [`flush_active`] waits for the writer thread to drain buffered lines.
const FLUSH_TIMEOUT: Duration = Duration::from_millis(1_500);

/// Short bounded wait used on the unhandled-exception crash path (never blocks on a held lock).
#[cfg(windows)]
const CRASH_FLUSH_TIMEOUT: Duration = Duration::from_millis(250);

fn sanitize_single_line(s: &str) -> String {
    s.replace(['\r', '\n'], " ").trim().to_owned()
}

/// Formats one structured JSONL log entry into a single plain-English `fablex.log` line with
/// human-readable summary first and `FX-*` diagnostic codes in parentheses at the end:
/// `[WARN] my_mod: Mod 'my_mod' disabled for this session: ... (FX-E304, FX-E407)`.
#[must_use]
pub fn format_plain_log_line(json_line: &str) -> String {
    let Ok(val) = serde_json::from_str::<Value>(json_line) else {
        return format!("[INFO] fablex: {}", sanitize_single_line(json_line));
    };

    let raw_level = val
        .get("level")
        .and_then(Value::as_str)
        .unwrap_or("info")
        .trim();
    let level = if raw_level.eq_ignore_ascii_case("warning") {
        "WARN".to_owned()
    } else if raw_level.is_empty() {
        "INFO".to_owned()
    } else {
        raw_level.to_ascii_uppercase()
    };

    let subject = val
        .get("mod_id")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .or_else(|| {
            val.get("mods")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            val.get("component")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "fablex".to_owned());

    let base_msg = val
        .get("message")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(sanitize_single_line)
        .or_else(|| {
            val.get("reloaded").and_then(Value::as_bool).map(|ok| {
                if ok {
                    "Hot-reloaded Lua scripts".to_owned()
                } else {
                    "Lua hot-reload failed; previous version kept running".to_owned()
                }
            })
        })
        .or_else(|| {
            val.get("plugin")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(|p| format!("Loading native plugin '{}'", sanitize_single_line(p)))
        })
        .unwrap_or_else(|| sanitize_single_line(json_line));

    let msg_with_why = match val
        .get("why")
        .and_then(Value::as_str)
        .map(sanitize_single_line)
        .filter(|w| !w.is_empty() && !base_msg.contains(w.as_str()))
    {
        Some(why) => format!("{base_msg} — {why}"),
        None => base_msg,
    };

    let mut codes: Vec<String> = Vec::new();
    if let Some(arr) = val.get("cause_codes").and_then(Value::as_array) {
        for item in arr.iter().filter_map(Value::as_str) {
            let trimmed = item.trim();
            if !trimmed.is_empty() && !codes.iter().any(|c| c == trimmed) {
                codes.push(trimmed.to_owned());
            }
        }
    }
    if let Some(code) = val
        .get("code")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !codes.iter().any(|c| c == code) {
            codes.push(code.to_owned());
        }
    }

    if codes.is_empty() {
        format!(
            "[{level}] {}: {msg_with_why}",
            sanitize_single_line(&subject)
        )
    } else {
        format!(
            "[{level}] {}: {msg_with_why} ({})",
            sanitize_single_line(&subject),
            codes.join(", ")
        )
    }
}

fn send_control_with_timeout(
    tx: &SyncSender<LogCommand>,
    mut cmd: LogCommand,
    timeout: Duration,
) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match tx.try_send(cmd) {
            Ok(()) => return true,
            Err(TrySendError::Full(returned)) if std::time::Instant::now() < deadline => {
                cmd = returned;
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(_) => return false,
        }
    }
}

enum LogCommand {
    Line(String),
    Flush(SyncSender<()>),
    Stop(SyncSender<()>),
}

struct ActiveSession {
    mods_dir: PathBuf,
    tx: SyncSender<LogCommand>,
    dropped: Arc<AtomicU64>,
    worker: Option<JoinHandle<()>>,
}

static ACTIVE: OnceLock<Mutex<Option<ActiveSession>>> = OnceLock::new();

fn active_slot() -> &'static Mutex<Option<ActiveSession>> {
    ACTIVE.get_or_init(|| Mutex::new(None))
}

/// Rotates any previous `fablex.jsonl` / `fablex.log` to `fablex.prev.jsonl` / `fablex.prev.log`
/// and starts the background buffered writer for `mods_dir/_runtime/logs/`.
pub(crate) fn start_session(mods_dir: &Path) {
    start_session_with_limits(mods_dir, DEFAULT_QUEUE_CAPACITY, DEFAULT_MAX_LOG_BYTES);
}

/// Starts a logging session with explicit queue capacity and file byte cap (for tests).
pub(crate) fn start_session_with_limits(mods_dir: &Path, queue_capacity: usize, max_bytes: u64) {
    // Cleanly stop any prior session first so rotated files are flushed before renaming.
    stop_active();

    let logs_dir = mods_dir.join("_runtime").join("logs");
    if fs::create_dir_all(&logs_dir).is_err() {
        return;
    }

    let current_path = logs_dir.join(CURRENT_LOG_FILE);
    let prev_path = logs_dir.join(PREVIOUS_LOG_FILE);
    if current_path.is_file() {
        let _ = fs::remove_file(&prev_path);
        let _ = fs::rename(&current_path, &prev_path);
    }

    let current_text_path = logs_dir.join(CURRENT_TEXT_LOG_FILE);
    let prev_text_path = logs_dir.join(PREVIOUS_TEXT_LOG_FILE);
    if current_text_path.is_file() {
        let _ = fs::remove_file(&prev_text_path);
        let _ = fs::rename(&current_text_path, &prev_text_path);
    }

    let Ok(file) = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&current_path)
    else {
        return;
    };

    let text_file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&current_text_path)
        .ok();

    let cap = queue_capacity.max(8);
    let (tx, rx) = mpsc::sync_channel::<LogCommand>(cap);
    let dropped = Arc::new(AtomicU64::new(0));
    let worker_dropped = Arc::clone(&dropped);

    let worker = std::thread::Builder::new()
        .name("fablex-log-writer".to_owned())
        .spawn(move || {
            let mut writer = BufWriter::with_capacity(16 * 1024, file);
            let mut text_writer = text_file.map(|f| BufWriter::with_capacity(16 * 1024, f));
            let mut json_bytes_written = 0u64;
            let mut json_cap_reached = false;
            let mut text_bytes_written = 0u64;
            let mut text_cap_reached = false;

            let mut write_capped = |jw: &mut BufWriter<File>,
                                    tw: &mut Option<BufWriter<File>>,
                                    line: &str| {
                if !json_cap_reached {
                    let needed = line.len() as u64 + 1;
                    if json_bytes_written.saturating_add(needed) > max_bytes {
                        json_cap_reached = true;
                        let notice = serde_json::json!({
                            "code": "FX-W091",
                            "level": "warn",
                            "component": "fablex-log",
                            "max_bytes": max_bytes,
                            "message": "Session log size cap reached; further lines suppressed",
                        })
                        .to_string();
                        let _ = writeln!(jw, "{notice}");
                        let _ = jw.flush();
                    } else if writeln!(jw, "{line}").is_ok() {
                        json_bytes_written = json_bytes_written.saturating_add(needed);
                    }
                }

                if let Some(ref mut plain_w) = tw {
                    if !text_cap_reached {
                        let plain_line = format_plain_log_line(line);
                        let needed = plain_line.len() as u64 + 1;
                        if text_bytes_written.saturating_add(needed) > max_bytes {
                            text_cap_reached = true;
                            let _ = writeln!(
                                plain_w,
                                "[WARN] fablex-log: Session log size cap reached; further lines suppressed (FX-W091)"
                            );
                            let _ = plain_w.flush();
                        } else if writeln!(plain_w, "{plain_line}").is_ok() {
                            text_bytes_written = text_bytes_written.saturating_add(needed);
                        }
                    }
                }
            };

            let flush_both = |jw: &mut BufWriter<File>, tw: &mut Option<BufWriter<File>>| {
                let _ = jw.flush();
                if let Some(ref mut plain_w) = tw {
                    let _ = plain_w.flush();
                }
            };

            type WriteCappedFn<'a> =
                dyn FnMut(&mut BufWriter<File>, &mut Option<BufWriter<File>>, &str) + 'a;

            let flush_dropped = |jw: &mut BufWriter<File>,
                                 tw: &mut Option<BufWriter<File>>,
                                 write_fn: &mut WriteCappedFn<'_>| {
                let n = worker_dropped.swap(0, Ordering::AcqRel);
                if n > 0 {
                    let drop_line = serde_json::json!({
                        "code": "FX-W090",
                        "level": "warn",
                        "component": "fablex-log",
                        "dropped": n,
                        "message": format!("{n} log line(s) dropped (log writer queue full)"),
                    })
                    .to_string();
                    write_fn(jw, tw, &drop_line);
                }
            };

            'worker: while let Ok(cmd) = rx.recv() {
                match cmd {
                    LogCommand::Line(line) => {
                        flush_dropped(&mut writer, &mut text_writer, &mut write_capped);
                        write_capped(&mut writer, &mut text_writer, &line);
                        // Batch any immediately queued lines, then flush when idle so
                        // `fablex.jsonl` and `fablex.log` stay promptly visible on disk.
                        while let Ok(next) = rx.try_recv() {
                            match next {
                                LogCommand::Line(l) => {
                                    flush_dropped(
                                        &mut writer,
                                        &mut text_writer,
                                        &mut write_capped,
                                    );
                                    write_capped(&mut writer, &mut text_writer, &l);
                                }
                                LogCommand::Flush(ack) => {
                                    flush_dropped(
                                        &mut writer,
                                        &mut text_writer,
                                        &mut write_capped,
                                    );
                                    flush_both(&mut writer, &mut text_writer);
                                    let _ = ack.send(());
                                }
                                LogCommand::Stop(ack) => {
                                    while let Ok(pending) = rx.try_recv() {
                                        if let LogCommand::Line(l) = pending {
                                            flush_dropped(
                                                &mut writer,
                                                &mut text_writer,
                                                &mut write_capped,
                                            );
                                            write_capped(&mut writer, &mut text_writer, &l);
                                        }
                                    }
                                    flush_dropped(
                                        &mut writer,
                                        &mut text_writer,
                                        &mut write_capped,
                                    );
                                    flush_both(&mut writer, &mut text_writer);
                                    let _ = ack.send(());
                                    break 'worker;
                                }
                            }
                        }
                        flush_both(&mut writer, &mut text_writer);
                    }
                    LogCommand::Flush(ack) => {
                        flush_dropped(&mut writer, &mut text_writer, &mut write_capped);
                        flush_both(&mut writer, &mut text_writer);
                        let _ = ack.send(());
                    }
                    LogCommand::Stop(ack) => {
                        while let Ok(pending) = rx.try_recv() {
                            if let LogCommand::Line(line) = pending {
                                flush_dropped(&mut writer, &mut text_writer, &mut write_capped);
                                write_capped(&mut writer, &mut text_writer, &line);
                            }
                        }
                        flush_dropped(&mut writer, &mut text_writer, &mut write_capped);
                        flush_both(&mut writer, &mut text_writer);
                        let _ = ack.send(());
                        break 'worker;
                    }
                }
            }
            flush_both(&mut writer, &mut text_writer);
        })
        .ok();

    let mut slot = active_slot().lock().unwrap_or_else(|e| e.into_inner());
    *slot = Some(ActiveSession {
        mods_dir: mods_dir.to_path_buf(),
        tx,
        dropped,
        worker,
    });
}

/// Non-blocking enqueue of a pre-formatted JSON line to the active `fablex.jsonl` / `fablex.log`
/// writer.
///
/// If no background session is running for `mods_dir` (for example in unit tests that call
/// `emit_log_plain` directly), falls back to a direct append so diagnostics are never lost.
pub(crate) fn enqueue_json(mods_dir: &Path, json_line: &str) {
    let sent = {
        let slot = active_slot().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(session) = slot.as_ref().filter(|s| s.mods_dir == mods_dir) {
            match session.tx.try_send(LogCommand::Line(json_line.to_owned())) {
                Ok(()) => true,
                Err(TrySendError::Full(_)) => {
                    session.dropped.fetch_add(1, Ordering::Relaxed);
                    true
                }
                Err(TrySendError::Disconnected(_)) => false,
            }
        } else {
            false
        }
    };

    if !sent {
        let logs_dir = mods_dir.join("_runtime").join("logs");
        if fs::create_dir_all(&logs_dir).is_ok() {
            if let Ok(mut f) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(logs_dir.join(CURRENT_LOG_FILE))
            {
                let _ = writeln!(f, "{json_line}");
            }
            let plain_line = format_plain_log_line(json_line);
            if let Ok(mut tf) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(logs_dir.join(CURRENT_TEXT_LOG_FILE))
            {
                let _ = writeln!(tf, "{plain_line}");
            }
        }
    }
}

/// Non-blocking enqueue of a structured mod log line (Lua `fablex.log.*` or native `host->log`)
/// to whichever session is currently active.
pub(crate) fn enqueue_mod_log(component: &str, mod_id: &str, level: &str, message: &str) {
    let slot = active_slot().lock().unwrap_or_else(|e| e.into_inner());
    let Some(session) = slot.as_ref() else {
        return;
    };
    let line = serde_json::json!({
        "level": level,
        "component": component,
        "mod_id": mod_id,
        "message": message,
    })
    .to_string();
    if let Err(TrySendError::Full(_)) = session.tx.try_send(LogCommand::Line(line)) {
        session.dropped.fetch_add(1, Ordering::Relaxed);
    }
}

/// Enqueues a JSON line to the currently active background logger (if any), without needing
/// the caller to know `mods_dir`.
fn enqueue_active_raw(line: String) {
    let slot = active_slot().lock().unwrap_or_else(|e| e.into_inner());
    let Some(session) = slot.as_ref() else {
        return;
    };
    if let Err(TrySendError::Full(_)) = session.tx.try_send(LogCommand::Line(line)) {
        session.dropped.fetch_add(1, Ordering::Relaxed);
    }
}

/// Flushes all queued log lines to disk, waiting up to [`FLUSH_TIMEOUT`].
///
/// Safe to call from shutdown and process exit paths.
pub(crate) fn flush_active() {
    let tx = {
        let slot = active_slot().lock().unwrap_or_else(|e| e.into_inner());
        slot.as_ref().map(|s| s.tx.clone())
    };
    let Some(tx) = tx else {
        return;
    };
    let (ack_tx, ack_rx) = mpsc::sync_channel(1);
    if send_control_with_timeout(&tx, LogCommand::Flush(ack_tx), FLUSH_TIMEOUT) {
        let _ = ack_rx.recv_timeout(FLUSH_TIMEOUT);
    }
}

/// Lock-safe best-effort flush for the unhandled-exception crash path: uses `try_lock`
/// so a crash inside the logging lock can never deadlock.
#[cfg(windows)]
pub(crate) fn flush_crash_best_effort() {
    let tx = match active_slot().try_lock() {
        Ok(slot) => slot.as_ref().map(|s| s.tx.clone()),
        Err(_) => None,
    };
    let Some(tx) = tx else {
        return;
    };
    let (ack_tx, ack_rx) = mpsc::sync_channel(1);
    if tx.try_send(LogCommand::Flush(ack_tx)).is_ok() {
        let _ = ack_rx.recv_timeout(CRASH_FLUSH_TIMEOUT);
    }
}

/// Flushes and shuts down the background writer thread cleanly (used by full in-process teardown).
pub(crate) fn stop_active() {
    let session = {
        let mut slot = active_slot().lock().unwrap_or_else(|e| e.into_inner());
        slot.take()
    };
    let Some(mut session) = session else {
        return;
    };
    let (ack_tx, ack_rx) = mpsc::sync_channel(1);
    if send_control_with_timeout(&session.tx, LogCommand::Stop(ack_tx), FLUSH_TIMEOUT) {
        let _ = ack_rx.recv_timeout(FLUSH_TIMEOUT);
    }
    drop(session.tx);
    if let Some(handle) = session.worker.take() {
        let _ = handle.join();
    }
}

/// `tracing_subscriber::Layer` forwarding runtime `tracing` events into the active
/// background `fablex.jsonl` / `fablex.log` writer.
///
/// Skips `fablex_lua_mod_log` and `fablex_native_mod_log` because those are routed directly
/// through [`enqueue_mod_log`] / per-tick log drain so they are written exactly once even
/// when another tracing subscriber won `try_init()`.
#[derive(Debug, Default)]
pub(crate) struct RuntimeTracingLayer;

struct EventVisitor {
    mod_id: Option<String>,
    message: Option<String>,
    extra: String,
}

impl EventVisitor {
    fn new() -> Self {
        Self {
            mod_id: None,
            message: None,
            extra: String::new(),
        }
    }
}

impl Visit for EventVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "mod_id" => self.mod_id = Some(value.to_owned()),
            "message" => self.message = Some(value.to_owned()),
            other => {
                if !self.extra.is_empty() {
                    self.extra.push(' ');
                }
                let _ = write!(&mut self.extra, "{other}={value}");
            }
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        match field.name() {
            "mod_id" => self.mod_id = Some(format!("{value:?}").trim_matches('"').to_owned()),
            "message" => self.message = Some(format!("{value:?}")),
            other => {
                if !self.extra.is_empty() {
                    self.extra.push(' ');
                }
                let _ = write!(&mut self.extra, "{other}={value:?}");
            }
        }
    }
}

impl<S: Subscriber> Layer<S> for RuntimeTracingLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        if *meta.level() > tracing::Level::INFO {
            return;
        }
        let target = meta.target();
        if matches!(
            target,
            "fablex_lua_mod_log" | "fablex_native_mod_log" | "fablex_stage::already_jsonl"
        ) {
            return;
        }
        let mut visitor = EventVisitor::new();
        event.record(&mut visitor);
        let msg = match (visitor.message, visitor.extra.is_empty()) {
            (Some(m), true) => m,
            (Some(m), false) => format!("{m} ({})", visitor.extra),
            (None, false) => visitor.extra,
            (None, true) => String::new(),
        };
        let level = meta.level().as_str().to_ascii_lowercase();
        let line = if let Some(mod_id) = visitor.mod_id {
            serde_json::json!({
                "level": level,
                "component": target,
                "mod_id": mod_id,
                "message": msg,
            })
            .to_string()
        } else {
            serde_json::json!({
                "level": level,
                "component": target,
                "message": msg,
            })
            .to_string()
        };
        enqueue_active_raw(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_human_readable_plain_log_lines_with_trailing_codes() {
        let disabled = serde_json::json!({
            "code": "FX-E407",
            "level": "warn",
            "component": "fablex-stage",
            "message": "Mod 'my_mod' disabled for this session: 2 game addresses not found after patch",
            "mod_id": "my_mod",
            "disabled": true,
            "cause_codes": ["FX-E304"],
        })
        .to_string();
        assert_eq!(
            format_plain_log_line(&disabled),
            "[WARN] my_mod: Mod 'my_mod' disabled for this session: 2 game addresses not found after patch (FX-E304, FX-E407)"
        );

        let reload_ok = serde_json::json!({
            "code": "FX-I020",
            "level": "info",
            "component": "fablex-hot-reload",
            "mod_id": "dropin_lua",
            "reloaded": true,
        })
        .to_string();
        assert_eq!(
            format_plain_log_line(&reload_ok),
            "[INFO] dropin_lua: Hot-reloaded Lua scripts (FX-I020)"
        );

        let lua_log = serde_json::json!({
            "level": "info",
            "component": "lua",
            "mod_id": "oakvale_eco",
            "message": "Shop prices initialized",
        })
        .to_string();
        assert_eq!(
            format_plain_log_line(&lua_log),
            "[INFO] oakvale_eco: Shop prices initialized"
        );
    }

    #[test]
    fn rotates_previous_session_and_enforces_size_cap_for_jsonl_and_plain_log() {
        let _guard = crate::RUNTIME_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("_runtime").join("logs");

        // Launch 1: write a distinctive marker.
        start_session_with_limits(dir.path(), 64, 4096);
        enqueue_json(
            dir.path(),
            r#"{"code":"FX-E304","level":"warn","mod_id":"my_mod","message":"first launch"}"#,
        );
        stop_active();

        let first = fs::read_to_string(logs.join(CURRENT_LOG_FILE)).unwrap();
        assert!(first.contains("first launch"), "{first}");
        let first_plain = fs::read_to_string(logs.join(CURRENT_TEXT_LOG_FILE)).unwrap();
        assert!(
            first_plain.contains("[WARN] my_mod: first launch (FX-E304)"),
            "{first_plain}"
        );

        // Launch 2: rotates launch 1 to fablex.prev.jsonl + fablex.prev.log and enforces 512-byte cap.
        start_session_with_limits(dir.path(), 64, 512);
        for i in 0..50 {
            enqueue_json(
                dir.path(),
                &format!(
                    r#"{{"level":"info","mod_id":"m","message":"session 2 line {i} xxxxxxxxxxxxxxxxxxxxxxxx"}}"#
                ),
            );
        }
        flush_active();
        stop_active();

        let prev = fs::read_to_string(logs.join(PREVIOUS_LOG_FILE)).unwrap();
        assert!(
            prev.contains("first launch"),
            "previous jsonl log must survive rotation"
        );
        let prev_plain = fs::read_to_string(logs.join(PREVIOUS_TEXT_LOG_FILE)).unwrap();
        assert!(
            prev_plain.contains("[WARN] my_mod: first launch (FX-E304)"),
            "previous plain log must survive rotation: {prev_plain}"
        );

        let cur = fs::read_to_string(logs.join(CURRENT_LOG_FILE)).unwrap();
        assert!(cur.contains("FX-W091"), "size cap notice expected: {cur}");
        assert!(
            cur.len() < 1024,
            "capped jsonl log grew unexpectedly: {} bytes",
            cur.len()
        );

        let cur_plain = fs::read_to_string(logs.join(CURRENT_TEXT_LOG_FILE)).unwrap();
        assert!(
            cur_plain.contains("FX-W091"),
            "plain log size cap notice expected: {cur_plain}"
        );
        assert!(
            cur_plain.len() < 1024,
            "capped plain log grew unexpectedly: {} bytes",
            cur_plain.len()
        );
    }
}
