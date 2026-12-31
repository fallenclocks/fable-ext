//! The live link: lets the author's own tools talk to the running game (`[dev] live_link`).
//!
//! Off by default. When it is on, the game listens on a pipe that only the same Windows user can
//! open, never on the network. Tools send one JSON object per line and get one back per request,
//! with the same `id`; several requests can be under way, from several tools at once.
//!
//! Lua and everything else that touches mods runs on the frame thread, inside
//! [`LiveLink::tick`], under [`FRAME_BUDGET`]. The rest (reading, parsing, log lines, turning
//! results into JSON text, writing) happens on two threads per tool, so a slow tool or a flood of
//! log lines costs the game nothing. With no request waiting, a frame costs one atomic load.
//!
//! | `op` | Fields | Result |
//! |---|---|---|
//! | `lua` | `code`, `mod` | the value of the code |
//! | `console` | `line` | the lines the in-game console would print |
//! | `reload` | `mod` | `null` |
//! | `mods` | | each Lua mod with its state and time per frame |
//! | `stats` | | frame number and what the link itself costs |
//! | `subscribe` | `mod`, `level`, `history` | `null`, then `log` and `problem` events |
//! | `watch` | `code`, `mod`, `every_ms` | `null`, then a `value` event for each change |
//! | `unwatch` | `watch` | `null` |
//! | `wait` | `code`, `mod`, `timeout_ms` | the first value that is neither `false` nor `nil` |

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use fablex_scene::live_link::{LiveInfo, LIVE_PROTOCOL, MAX_REQUEST_BYTES};
use fablex_script::console::{ConsoleLevel, CONSOLE_MOD_ID};
use fablex_script::{Console, ModVmStatus, ScriptHost};
use serde::Deserialize;
use serde_json::{json, Value};

#[cfg(windows)]
#[path = "pipe.rs"]
mod transport;
#[cfg(unix)]
#[path = "socket.rs"]
mod transport;

/// Time per frame for requests. One request always runs, however long it takes.
pub const FRAME_BUDGET: Duration = Duration::from_millis(2);
/// How long a frame that answered a request looks out for the next one.
const FOLLOW_UP: Duration = Duration::from_micros(200);
/// Tools connected at the same time.
pub const MAX_CLIENTS: usize = 16;
/// Requests of one tool that may be under way. Its next line is read when one is done.
const MAX_UNDER_WAY: usize = 1024;
/// Watches and waits of all tools together.
const MAX_TIMED: usize = 256;
/// A game that draws no frame for this long gets its requests answered with an error.
const NO_FRAME_LIMIT: Duration = Duration::from_secs(10);
/// How often new log lines are collected for a tool that asked for them.
const LOG_INTERVAL: Duration = Duration::from_millis(10);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One request line.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Request {
    id: Value,
    op: String,
    code: String,
    line: String,
    #[serde(rename = "mod")]
    mod_id: Option<String>,
    level: Option<String>,
    history: bool,
    every_ms: Option<u64>,
    timeout_ms: Option<u64>,
    watch: Value,
}

/// What the frame thread hands to a tool's writer thread.
enum Out {
    Result(Value, Result<Value, String>),
    Changed {
        id: Value,
        frame: u64,
        value: Value,
    },
    Ended {
        id: Value,
        error: String,
    },
    /// `Some` until the writer thread took it.
    Subscribe(Option<LogFilter>),
}

struct LogFilter {
    mod_id: Option<String>,
    level: ConsoleLevel,
    logs: u64,
    problems: u64,
}

/// One connected tool.
struct Client {
    out: Sender<Out>,
    /// Requests without a result plus messages that are not written yet.
    under_way: AtomicUsize,
    closed: AtomicBool,
    /// `wait` requests that nobody answered yet.
    waits: Mutex<Vec<Value>>,
}

impl Client {
    /// Whether the caller is the one who answers the wait `id`.
    fn end_wait(&self, id: &Value) -> bool {
        let mut waits = lock(&self.waits);
        let place = waits.iter().position(|w| w == id);
        place.map(|i| waits.swap_remove(i)).is_some()
    }

    fn send(&self, message: Out) {
        // The writer thread is gone when the tool is.
        let _ = self.out.send(message);
    }
}

struct Job {
    client: Arc<Client>,
    request: Request,
}

enum TimedKind {
    /// Holds the last value sent.
    Watch(Option<Value>),
    Wait {
        until: Instant,
    },
}

/// Lua that runs again and again.
struct Timed {
    client: Arc<Client>,
    id: Value,
    mod_id: Option<String>,
    code: String,
    every: Duration,
    next: Instant,
    kind: TimedKind,
}

/// Shared by the frame thread and the threads of the tools.
struct Hub {
    host: Arc<ScriptHost>,
    jobs: Mutex<VecDeque<Job>>,
    /// Requests that wait for a frame plus watches and waits. Zero means that a frame has
    /// nothing to do.
    work: AtomicUsize,
    frame: AtomicU64,
    /// Milliseconds after `started` of the last frame.
    last_frame_ms: AtomicU64,
    started: Instant,
    stopping: AtomicBool,
    clients: AtomicUsize,
    requests: AtomicU64,
    /// Time spent in frames that had work, and how many there were.
    busy_ns: AtomicU64,
    busy_frames: AtomicU64,
}

impl Hub {
    fn no_frame_for(&self) -> Duration {
        let last = Duration::from_millis(self.last_frame_ms.load(Ordering::Relaxed));
        self.started.elapsed().saturating_sub(last)
    }

    /// Takes the jobs that `pick` chooses out of the queue.
    fn take_jobs(&self, pick: impl Fn(&Job) -> bool) -> Vec<Job> {
        let mut jobs = lock(&self.jobs);
        let (taken, kept) = std::mem::take(&mut *jobs).into_iter().partition(pick);
        *jobs = kept;
        drop(jobs);
        let taken: Vec<Job> = taken.into();
        self.work.fetch_sub(taken.len(), Ordering::AcqRel);
        taken
    }
}

/// The running link. Belongs to the runtime; dropping it disconnects every tool.
pub struct LiveLink {
    hub: Arc<Hub>,
    console: Console,
    timed: Vec<Timed>,
    listener: Arc<transport::Listener>,
    accept: Option<JoinHandle<()>>,
    mods_dir: PathBuf,
}

impl std::fmt::Debug for LiveLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveLink").finish_non_exhaustive()
    }
}

impl LiveLink {
    /// Starts to listen and writes `_runtime/live.json`. `console` runs the `console` requests.
    pub fn start(mods_dir: &Path, host: Arc<ScriptHost>, console: Console) -> io::Result<Self> {
        let listener = Arc::new(transport::Listener::new()?);
        let hub = Arc::new(Hub {
            host,
            jobs: Mutex::default(),
            work: AtomicUsize::new(0),
            frame: AtomicU64::new(0),
            last_frame_ms: AtomicU64::new(0),
            started: Instant::now(),
            stopping: AtomicBool::new(false),
            clients: AtomicUsize::new(0),
            requests: AtomicU64::new(0),
            busy_ns: AtomicU64::new(0),
            busy_frames: AtomicU64::new(0),
        });
        let accept = std::thread::Builder::new()
            .name("fablex-live".to_owned())
            .spawn({
                let (hub, listener) = (Arc::clone(&hub), Arc::clone(&listener));
                move || accept_loop(&hub, &listener)
            })?;
        let link = Self {
            hub,
            console,
            timed: Vec::new(),
            listener,
            accept: Some(accept),
            mods_dir: mods_dir.to_path_buf(),
        };
        LiveInfo {
            protocol: LIVE_PROTOCOL.to_owned(),
            address: link.listener.address().to_owned(),
            pid: std::process::id(),
        }
        .save(mods_dir)?;
        Ok(link)
    }

    /// Name of the pipe.
    #[must_use]
    pub fn address(&self) -> &str {
        self.listener.address()
    }

    /// Runs waiting requests. Called once per frame on the frame thread.
    #[inline]
    pub fn tick(&mut self, frame: u64) {
        let hub = &self.hub;
        hub.frame.store(frame, Ordering::Relaxed);
        if hub.work.load(Ordering::Acquire) != 0 {
            self.run(frame);
        }
        // Only read when a tool is connected, so an idle frame does not ask for the time.
        if self.hub.clients.load(Ordering::Relaxed) != 0 {
            let now = self.hub.started.elapsed().as_millis() as u64;
            self.hub.last_frame_ms.store(now, Ordering::Relaxed);
        }
    }

    #[cold]
    fn run(&mut self, frame: u64) {
        let start = Instant::now();
        self.run_timed(start, frame);
        let mut ran = false;
        while start.elapsed() < FRAME_BUDGET || !ran {
            let next = lock(&self.hub.jobs).pop_front();
            let Some(job) = next else {
                if ran && self.follow_up(start) {
                    continue;
                }
                break;
            };
            ran = true;
            self.hub.work.fetch_sub(1, Ordering::AcqRel);
            if !job.client.closed.load(Ordering::Acquire) {
                self.run_job(job, start);
            }
        }
        let spent = start.elapsed().as_nanos() as u64;
        self.hub.busy_ns.fetch_add(spent, Ordering::Relaxed);
        self.hub.busy_frames.fetch_add(1, Ordering::Relaxed);
    }

    /// Whether another request arrives right away. A tool that waits for each answer before it
    /// asks again would get one answer per frame without this.
    fn follow_up(&self, start: Instant) -> bool {
        let empty = Instant::now();
        while empty.elapsed() < FOLLOW_UP && start.elapsed() < FRAME_BUDGET {
            if self.hub.work.load(Ordering::Acquire) > self.timed.len() {
                return true;
            }
            // No sleep: Windows would wake this thread much later.
            std::hint::spin_loop();
        }
        false
    }

    fn run_job(&mut self, job: Job, now: Instant) {
        let Job { client, request } = job;
        let id = request.id;
        let mod_id = request.mod_id.as_deref();
        let result = match request.op.as_str() {
            "lua" => eval(&self.hub.host, mod_id, &request.code),
            "console" => Ok(self.console_line(&request.line)),
            "reload" => match mod_id {
                Some(m) => self
                    .hub
                    .host
                    .reload_mod(m)
                    .map(|()| Value::Null)
                    .map_err(|d| format!("{}: {}", d.code, d.what)),
                None => Err("reload needs `mod`".to_owned()),
            },
            "mods" => Ok(mods(&self.hub.host)),
            "stats" => Ok(self.stats()),
            "unwatch" => {
                let before = self.timed.len();
                self.timed.retain(|t| {
                    !(Arc::ptr_eq(&t.client, &client)
                        && t.id == request.watch
                        && matches!(t.kind, TimedKind::Watch(_)))
                });
                let gone = before - self.timed.len();
                self.hub.work.fetch_sub(gone, Ordering::AcqRel);
                if gone == 0 {
                    Err("no such watch".to_owned())
                } else {
                    Ok(Value::Null)
                }
            }
            "watch" | "wait" if self.timed.len() >= MAX_TIMED => {
                Err(format!("more than {MAX_TIMED} watches and waits"))
            }
            op @ ("watch" | "wait") => {
                let watch = op == "watch";
                self.hub.work.fetch_add(1, Ordering::AcqRel);
                self.timed.push(Timed {
                    client: Arc::clone(&client),
                    id: id.clone(),
                    mod_id: request.mod_id,
                    code: request.code,
                    every: Duration::from_millis(request.every_ms.unwrap_or(if watch {
                        100
                    } else {
                        0
                    })),
                    next: now,
                    kind: if watch {
                        TimedKind::Watch(None)
                    } else {
                        let ms = request.timeout_ms.unwrap_or(30_000).min(3_600_000);
                        TimedKind::Wait {
                            until: now + Duration::from_millis(ms),
                        }
                    },
                });
                if !watch {
                    lock(&client.waits).push(id);
                    return;
                }
                Ok(Value::Null)
            }
            other => Err(format!("unknown op '{other}'")),
        };
        client.send(Out::Result(id, result));
    }

    /// Runs the watches and waits that are due, the longest waiting first, within the budget.
    fn run_timed(&mut self, start: Instant, frame: u64) {
        if self.timed.is_empty() {
            return;
        }
        let host = &self.hub.host;
        let before = self.timed.len();
        let mut over = false;
        self.timed.sort_by_key(|t| t.next);
        self.timed.retain_mut(|t| {
            if t.client.closed.load(Ordering::Acquire) {
                return false;
            }
            if over || t.next > start {
                return true;
            }
            // A tool that does not keep up gets fewer values, not a growing backlog.
            if matches!(t.kind, TimedKind::Watch(_))
                && t.client.under_way.load(Ordering::Acquire) >= MAX_UNDER_WAY
            {
                return true;
            }
            let result = eval(host, t.mod_id.as_deref(), &t.code);
            t.next = start + t.every;
            over = start.elapsed() >= FRAME_BUDGET;
            match &mut t.kind {
                TimedKind::Watch(last) => match result {
                    Ok(value) => {
                        if last.as_ref() != Some(&value) {
                            t.client.under_way.fetch_add(1, Ordering::AcqRel);
                            t.client.send(Out::Changed {
                                id: t.id.clone(),
                                frame,
                                value: value.clone(),
                            });
                            *last = Some(value);
                        }
                        true
                    }
                    Err(error) => {
                        t.client.under_way.fetch_add(1, Ordering::AcqRel);
                        t.client.send(Out::Ended {
                            id: t.id.clone(),
                            error,
                        });
                        false
                    }
                },
                TimedKind::Wait { until } => {
                    let answer = match result {
                        Ok(Value::Null | Value::Bool(false)) if start < *until => return true,
                        Ok(Value::Null | Value::Bool(false)) => {
                            Err("timed out: the condition did not come true".to_owned())
                        }
                        other => other,
                    };
                    if t.client.end_wait(&t.id) {
                        t.client.send(Out::Result(t.id.clone(), answer));
                    }
                    false
                }
            }
        });
        self.hub
            .work
            .fetch_sub(before - self.timed.len(), Ordering::AcqRel);
    }

    fn console_line(&mut self, line: &str) -> Value {
        // Only what this line prints.
        self.console.submit("clear");
        self.console.submit(line);
        let echo = format!("> {}", line.trim());
        self.console
            .view()
            .lines
            .into_iter()
            .map(|l| l.text)
            .filter(|text| *text != echo)
            .collect()
    }

    fn stats(&self) -> Value {
        let load = |a: &AtomicU64| a.load(Ordering::Relaxed);
        let frames = load(&self.hub.busy_frames);
        json!({
            "frame": load(&self.hub.frame),
            "tools": self.hub.clients.load(Ordering::Relaxed),
            "requests": load(&self.hub.requests),
            "watches": self.timed.len(),
            "frames_with_work": frames,
            "avg_us_per_frame_with_work": if frames == 0 {
                0.0
            } else {
                load(&self.hub.busy_ns) as f64 / 1000.0 / frames as f64
            },
        })
    }

    /// Removes `live.json` without waiting for any thread, for when the game process ends.
    pub fn forget(&self) {
        let _ = std::fs::remove_file(LiveInfo::path(&self.mods_dir));
    }
}

impl Drop for LiveLink {
    fn drop(&mut self) {
        self.forget();
        self.hub.stopping.store(true, Ordering::Release);
        self.listener.stop();
        // Every tool's threads end with the accept thread, which waits for them.
        if let Some(thread) = self.accept.take() {
            let _ = thread.join();
        }
    }
}

/// Runs `code` in the VM of `mod_id`, or in the console's own.
fn eval(host: &ScriptHost, mod_id: Option<&str>, code: &str) -> Result<Value, String> {
    let mod_id = match mod_id {
        Some(m) => m,
        None => {
            if host.mod_status(CONSOLE_MOD_ID) != Some(ModVmStatus::Active) {
                host.load_inline_mod(CONSOLE_MOD_ID, "console.lua", "", None, None)
                    .map_err(|d| d.what)?;
            }
            CONSOLE_MOD_ID
        }
    };
    host.try_in_mod(mod_id, "live", code)
}

fn mods(host: &ScriptHost) -> Value {
    let stats = host.frame_stats();
    host.loaded_mod_ids()
        .into_iter()
        .filter(|id| id != CONSOLE_MOD_ID)
        .map(|id| {
            let state = match host.mod_status(&id) {
                Some(ModVmStatus::Active) => "active",
                Some(ModVmStatus::Suspended) => "suspended",
                _ => "off_after_error",
            };
            let time = stats.iter().find(|s| s.mod_id == id);
            json!({
                "mod": id,
                "state": state,
                "avg_ms": time.map_or(0.0, |s| s.avg_ms),
                "peak_ms": time.map_or(0.0, |s| s.peak.as_secs_f64() * 1000.0),
            })
        })
        .collect()
}

fn accept_loop(hub: &Arc<Hub>, listener: &transport::Listener) {
    let mut open: Vec<(transport::Closer, JoinHandle<()>)> = Vec::new();
    loop {
        let conn = listener.accept();
        if hub.stopping.load(Ordering::Acquire) {
            break;
        }
        open.retain(|(_, thread)| !thread.is_finished());
        let Ok((read, write, closer)) = conn else {
            // Out of handles or memory: do not spin.
            std::thread::sleep(Duration::from_millis(200));
            continue;
        };
        if open.len() >= MAX_CLIENTS {
            closer.close();
            continue;
        }
        let hub = Arc::clone(hub);
        let on_close = closer.clone();
        let thread = std::thread::Builder::new()
            .name("fablex-live-tool".to_owned())
            .spawn(move || serve(&hub, read, write, &on_close));
        if let Ok(thread) = thread {
            open.push((closer, thread));
        }
    }
    for (closer, _) in &open {
        closer.close();
    }
    for (_, thread) in open {
        let _ = thread.join();
    }
}

/// Reads one tool's requests until it leaves.
fn serve(
    hub: &Arc<Hub>,
    read: impl Read,
    write: impl Write + Send + 'static,
    closer: &transport::Closer,
) {
    let (out, inbox) = std::sync::mpsc::channel();
    let client = Arc::new(Client {
        out,
        under_way: AtomicUsize::new(0),
        closed: AtomicBool::new(false),
        waits: Mutex::default(),
    });
    // A frame that was drawn before anyone connected left no time.
    hub.last_frame_ms
        .store(hub.started.elapsed().as_millis() as u64, Ordering::Relaxed);
    hub.clients.fetch_add(1, Ordering::AcqRel);
    let writer = std::thread::Builder::new()
        .name("fablex-live-write".to_owned())
        .spawn({
            let (hub, client, closer) = (Arc::clone(hub), Arc::clone(&client), closer.clone());
            move || {
                write_loop(&hub, &client, &inbox, write);
                client.closed.store(true, Ordering::Release);
                closer.close();
            }
        });
    if let Ok(writer) = writer {
        read_loop(hub, &client, read);
        client.closed.store(true, Ordering::Release);
        closer.close();
        let _ = writer.join();
    }
    hub.take_jobs(|j| Arc::ptr_eq(&j.client, &client));
    hub.clients.fetch_sub(1, Ordering::AcqRel);
}

fn read_loop(hub: &Hub, client: &Arc<Client>, read: impl Read) {
    let mut read = BufReader::with_capacity(64 * 1024, read);
    let mut line = Vec::new();
    loop {
        line.clear();
        let limit = MAX_REQUEST_BYTES as u64 + 1;
        match (&mut read).take(limit).read_until(b'\n', &mut line) {
            Ok(n) if n > 0 => {}
            _ => return,
        }
        if line.last() != Some(&b'\n') {
            // Too long, or the tool left in the middle of a line.
            if line.len() as u64 == limit {
                client.under_way.fetch_add(1, Ordering::AcqRel);
                let why = format!("a request may have {MAX_REQUEST_BYTES} bytes at most");
                client.send(Out::Result(Value::Null, Err(why)));
                while client.under_way.load(Ordering::Acquire) != 0
                    && !client.closed.load(Ordering::Acquire)
                {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            return;
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        while client.under_way.load(Ordering::Acquire) >= MAX_UNDER_WAY {
            if client.closed.load(Ordering::Acquire) {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        client.under_way.fetch_add(1, Ordering::AcqRel);
        hub.requests.fetch_add(1, Ordering::Relaxed);
        match serde_json::from_slice::<Request>(&line) {
            Err(err) => client.send(Out::Result(Value::Null, Err(format!("bad request: {err}")))),
            Ok(request) if request.op == "subscribe" => {
                let level = request.level.as_deref().unwrap_or("trace");
                let result = match ConsoleLevel::parse(level) {
                    None => Err(format!("unknown level '{level}'")),
                    Some(level) => {
                        let from = |now: u64| if request.history { 0 } else { now };
                        client.send(Out::Subscribe(Some(LogFilter {
                            mod_id: request.mod_id,
                            level,
                            logs: from(hub.host.logs_batch(u64::MAX).next),
                            problems: from(hub.host.diagnostics_batch(u64::MAX).next),
                        })));
                        Ok(Value::Null)
                    }
                };
                client.send(Out::Result(request.id, result));
            }
            Ok(request) => {
                hub.work.fetch_add(1, Ordering::AcqRel);
                lock(&hub.jobs).push_back(Job {
                    client: Arc::clone(client),
                    request,
                });
            }
        }
    }
}

/// Writes results and events. Everything that is ready goes out in one write.
fn write_loop(hub: &Hub, client: &Arc<Client>, inbox: &Receiver<Out>, mut write: impl Write) {
    let mut text: Vec<u8> = Vec::with_capacity(8 * 1024);
    let hello = json!({
        "event": "hello",
        "protocol": LIVE_PROTOCOL,
        "fablex": env!("CARGO_PKG_VERSION"),
        "pid": std::process::id(),
    });
    push_line(&mut text, &hello);
    let mut filter: Option<LogFilter> = None;
    let mut done = 0;
    loop {
        if !text.is_empty() {
            if write.write_all(&text).and_then(|()| write.flush()).is_err() {
                return;
            }
            text.clear();
            text.shrink_to(256 * 1024);
            client.under_way.fetch_sub(done, Ordering::AcqRel);
            done = 0;
        }
        let wait = if filter.is_some() {
            LOG_INTERVAL
        } else {
            Duration::from_secs(1)
        };
        let mut ready = match inbox.recv_timeout(wait) {
            Ok(message) => vec![message],
            Err(RecvTimeoutError::Timeout) => Vec::new(),
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if client.closed.load(Ordering::Acquire) {
            return;
        }
        ready.extend(inbox.try_iter().take(MAX_UNDER_WAY));
        ready.retain_mut(|message| match message {
            Out::Subscribe(new) => {
                filter = new.take();
                false
            }
            _ => true,
        });
        // Log lines first, so a tool has what its code logged when the result arrives.
        if let Some(filter) = &mut filter {
            push_logs(&mut text, &hub.host, filter);
        }
        done += ready.len();
        for message in ready {
            let line = match message {
                Out::Result(id, Ok(value)) => json!({"id": id, "ok": true, "result": value}),
                Out::Result(id, Err(error)) => json!({"id": id, "ok": false, "error": error}),
                Out::Changed { id, frame, value } => {
                    json!({"event": "value", "id": id, "frame": frame, "value": value})
                }
                Out::Ended { id, error } => json!({"event": "ended", "id": id, "error": error}),
                Out::Subscribe(_) => continue,
            };
            push_line(&mut text, &line);
        }
        if hub.no_frame_for() >= NO_FRAME_LIMIT {
            let why = format!(
                "the game has not drawn a frame for {} seconds (is it loading, minimized or stopped?)",
                NO_FRAME_LIMIT.as_secs()
            );
            let jobs = hub.take_jobs(|j| Arc::ptr_eq(&j.client, client));
            let waits = std::mem::take(&mut *lock(&client.waits));
            for id in jobs.into_iter().map(|j| j.request.id).chain(waits) {
                let answer = json!({"id": id, "ok": false, "error": why});
                push_line(&mut text, &answer);
                done += 1;
            }
        }
    }
}

fn push_line(text: &mut Vec<u8>, value: &Value) {
    // Writing JSON into memory cannot fail.
    let _ = serde_json::to_writer(&mut *text, value);
    text.push(b'\n');
}

/// Adds the log lines and problems since the last call.
fn push_logs(text: &mut Vec<u8>, host: &ScriptHost, filter: &mut LogFilter) {
    let wanted = |level: &str, mods: &[&str]| {
        ConsoleLevel::parse(level).is_none_or(|l| l >= filter.level)
            && filter
                .mod_id
                .as_deref()
                .is_none_or(|want| mods.contains(&want))
    };
    let logs = host.logs_batch(filter.logs);
    let problems = host.diagnostics_batch(filter.problems);
    if logs.missed + problems.missed > 0 {
        let count = logs.missed + problems.missed;
        push_line(text, &json!({"event": "missed", "count": count}));
    }
    for entry in &logs.entries {
        if wanted(entry.level, &[&entry.mod_id]) {
            push_line(
                text,
                &json!({"event": "log", "mod": entry.mod_id, "level": entry.level, "text": entry.message}),
            );
        }
    }
    for d in &problems.entries {
        let mods: Vec<&str> = d.mods.iter().map(String::as_str).collect();
        let level = d.severity.to_string();
        if wanted(&level, &mods) {
            push_line(
                text,
                &json!({
                    "event": "problem",
                    "code": d.code.as_str(),
                    "level": level,
                    "mods": d.mods,
                    "text": d.what,
                    "why": d.why,
                    "fix": d.how_to_fix,
                    "location": d.location,
                }),
            );
        }
    }
    filter.logs = logs.next;
    filter.problems = problems.next;
}
