//! UI-agnostic in-game console core.
//!
//! [`Console`] owns everything the overlay needs except pixels: a bounded log ring
//! merging `fablex.log.*` output and structured diagnostics, a level and text filter,
//! command history, built-in commands, and Lua execution through the existing
//! [`ScriptHost`] (so per-mod sandboxing, memory and instruction quotas, and
//! quarantine all still apply). Rendering code reads a plain-data [`ConsoleView`].
//!
//! # Commands
//!
//! | Input | Effect |
//! |---|---|
//! | `help` | list commands |
//! | `mods` | loaded mods, status, quarantined list |
//! | `ids [filter]` | address library IDs: kind, state, value (explorer, else [`IdSource`]) |
//! | `types [filter]` | RTTI types from the configured [`Explorer`] |
//! | `type <name>` | one type: bases, vtable slots, known fields and IDs, live instances |
//! | `inspect <0xaddr or data id>` | read-only view of one live object |
//! | `actor list` | loaded actors |
//! | `actor explain player\|<handle>` | which mod and rule set the actor's body, with losers |
//! | `trace <seam> [count\|off]` | enable tracing and show recent value pipeline traces |
//! | `clear` | clear the visible buffer |
//! | `lua <code>` | run Lua in the console VM (same as plain input) |
//! | `run <mod_id> <code>` | run Lua inside that mod's VM |
//! | anything else | run as Lua in the console VM |
//!
//! The console VM is an ordinary sandboxed mod VM named [`CONSOLE_MOD_ID`]. Because the
//! host quarantines a VM on any script error, a failing console line quarantines it and
//! the console transparently reboots a fresh VM on the next line (console globals are
//! lost). `run <mod_id>` has the host's normal semantics: an error or quota trip there
//! quarantines that mod.
//!
//! # Rendering
//!
//! The overlay window lives in `fablex-stage` (`console_window.rs`) and draws through
//! `fablex_bridge_api::WidgetUi`; this sketch is what it does:
//!
//! ```text
//! // once per frame, inside the console window:
//! console.sync();                                   // pull new logs/diagnostics
//! let view = console.view();
//! for line in &view.lines { PushStyleColor(line.color.rgba()); TextUnformatted(&line.text); }
//! if view.scroll_to_bottom { SetScrollHereY(1.0) }
//! // InputText callback: Up -> console.history_prev(buf), Down -> console.history_next()
//! // on Enter: console.submit(buf); buf.clear();
//! // level combo -> console.set_min_level(..); filter box -> console.set_text_filter(..)
//! ```

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use fablex_bridge_api::Explorer;
use fablex_scene::{Diagnostic, Severity};
use serde_json::Value as JsonValue;

use crate::action_marks::ActionMarkController;
use crate::history::{clip_string, TextWeight};
use crate::host::ScriptHost;
use crate::runtime::ModVmStatus;

/// `mod_id` of the sandboxed VM that plain console input runs in.
pub const CONSOLE_MOD_ID: &str = "fablex-console";
/// Default ring buffer capacity in lines.
pub const DEFAULT_LINE_CAPACITY: usize = 2000;
/// Longest console line kept, in bytes; the rest is cut.
pub const MAX_CONSOLE_LINE_BYTES: usize = 32 * 1024;
/// Maximum text the console keeps over all its lines, in bytes.
pub const MAX_CONSOLE_TEXT_BYTES: usize = 2 * 1024 * 1024;
/// Default command history capacity.
pub const DEFAULT_HISTORY_CAPACITY: usize = 100;
/// Maximum accepted input length in bytes; longer input is rejected.
pub const MAX_INPUT_BYTES: usize = 4096;
/// Maximum nesting depth rendered when pretty-printing a result.
pub const MAX_PRINT_DEPTH: usize = 4;
/// Maximum array elements / object entries rendered per container.
pub const MAX_PRINT_ITEMS: usize = 32;
/// Maximum characters rendered per string value.
pub const MAX_PRINT_STRING: usize = 200;
/// Maximum lines produced by a single result.
pub const MAX_PRINT_LINES: usize = 200;

/// Severity of a console line; ordered so it can be used as a minimum-level filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ConsoleLevel {
    /// `fablex.log.trace`.
    Trace,
    /// `fablex.log.debug`.
    Debug,
    /// `fablex.log.info` and informational diagnostics.
    Info,
    /// `fablex.log.warn` and warning diagnostics.
    Warn,
    /// `fablex.log.error` and error diagnostics.
    Error,
}

impl ConsoleLevel {
    /// Parses a log level name as emitted by `fablex.log.*` (case-insensitive).
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "trace" => Some(Self::Trace),
            "debug" => Some(Self::Debug),
            "info" => Some(Self::Info),
            "warn" | "warning" => Some(Self::Warn),
            "error" => Some(Self::Error),
            _ => None,
        }
    }

    /// Lower-case display name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Trace => "trace",
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

/// What produced a console line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// Echo of user input (never level-filtered).
    Input,
    /// Command or Lua result text (never level-filtered).
    Output,
    /// A `fablex.log.*` entry.
    Log(ConsoleLevel),
    /// A structured host diagnostic.
    Diagnostic(ConsoleLevel),
}

/// Colour hint for the renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorHint {
    /// Echoed input.
    Input,
    /// Results.
    Result,
    /// Trace/debug.
    Dim,
    /// Info.
    Normal,
    /// Warnings.
    Warn,
    /// Errors.
    Error,
}

impl ColorHint {
    /// Suggested RGBA colour (0..1 floats).
    #[must_use]
    pub const fn rgba(self) -> [f32; 4] {
        match self {
            Self::Input => [0.55, 0.80, 1.00, 1.0],
            Self::Result => [0.65, 0.95, 0.65, 1.0],
            Self::Dim => [0.55, 0.55, 0.55, 1.0],
            Self::Normal => [0.90, 0.90, 0.90, 1.0],
            Self::Warn => [1.00, 0.80, 0.30, 1.0],
            Self::Error => [1.00, 0.40, 0.40, 1.0],
        }
    }
}

impl LineKind {
    /// Colour hint for this kind.
    #[must_use]
    pub const fn color(self) -> ColorHint {
        match self {
            Self::Input => ColorHint::Input,
            Self::Output => ColorHint::Result,
            Self::Log(l) | Self::Diagnostic(l) => match l {
                ConsoleLevel::Trace | ConsoleLevel::Debug => ColorHint::Dim,
                ConsoleLevel::Info => ColorHint::Normal,
                ConsoleLevel::Warn => ColorHint::Warn,
                ConsoleLevel::Error => ColorHint::Error,
            },
        }
    }

    fn level(self) -> Option<ConsoleLevel> {
        match self {
            Self::Log(l) | Self::Diagnostic(l) => Some(l),
            Self::Input | Self::Output => None,
        }
    }
}

/// One stored console line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleLine {
    /// Producer / severity.
    pub kind: LineKind,
    /// Source label (mod id, error code, or empty).
    pub source: String,
    /// Single-line text.
    pub text: String,
}

impl TextWeight for ConsoleLine {
    fn text_bytes(&self) -> usize {
        self.source.len() + self.text.len()
    }
}

impl ConsoleLine {
    fn rendered(&self) -> String {
        if self.source.is_empty() {
            self.text.clone()
        } else {
            format!("[{}] {}", self.source, self.text)
        }
    }
}

/// Resolution state of an ID reported by an [`IdSource`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdStatus {
    /// Resolved to an address.
    Resolved,
    /// Known but not resolvable (yet).
    Unresolved,
}

/// One ID row for the `ids` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdEntry {
    /// ID name.
    pub name: String,
    /// Resolution status.
    pub status: IdStatus,
    /// Resolved address, if any.
    pub address: Option<u64>,
}

/// Provider of resolved-ID information, implemented by the address library layer.
pub trait IdSource: Send + Sync {
    /// Returns entries whose name contains `filter` (case-insensitive; empty = all),
    /// in a stable order. The console truncates long lists.
    fn list_ids(&self, filter: &str) -> Vec<IdEntry>;
}

/// A renderable line in a [`ConsoleView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewLine {
    /// Full display text (source prefix included).
    pub text: String,
    /// Colour hint.
    pub color: ColorHint,
}

/// Plain-data snapshot for the UI layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleView {
    /// Visible lines after filtering, oldest first.
    pub lines: Vec<ViewLine>,
    /// Prompt string.
    pub prompt: &'static str,
    /// Active minimum level.
    pub min_level: ConsoleLevel,
    /// Active text filter.
    pub text_filter: String,
    /// Lines hidden by the filters.
    pub hidden_count: usize,
    /// Lines evicted from the ring since start.
    pub dropped_count: u64,
    /// True when new lines arrived since the previous [`Console::view`] call.
    pub scroll_to_bottom: bool,
}

/// Time one mod's native plugins take, for `perf`.
#[derive(Debug, Clone, PartialEq)]
pub struct NativePerfRow {
    /// Mod ID.
    pub mod_id: String,
    /// Average milliseconds per frame.
    pub avg_ms: f64,
    /// Milliseconds in the last frame.
    pub last_ms: f64,
    /// Milliseconds in the worst frame.
    pub peak_ms: f64,
    /// Milliseconds of the slowest single call.
    pub slowest_call_ms: f64,
    /// What the slowest single call was; empty before the first call.
    pub slowest_call: String,
}

/// Returns the current [`NativePerfRow`]s.
pub type NativePerfSource = Arc<dyn Fn() -> Vec<NativePerfRow> + Send + Sync>;

/// The console state machine.
pub struct Console {
    host: Arc<ScriptHost>,
    ids: Option<Arc<dyn IdSource>>,
    explorer: Option<Arc<dyn Explorer>>,
    native_perf: Option<NativePerfSource>,
    action_marks: Option<Arc<Mutex<ActionMarkController>>>,
    lines: VecDeque<ConsoleLine>,
    line_bytes: usize,
    capacity: usize,
    dropped: u64,
    min_level: ConsoleLevel,
    text_filter: String,
    log_cursor: u64,
    diag_cursor: u64,
    history: VecDeque<String>,
    history_capacity: usize,
    history_pos: Option<usize>,
    draft: String,
    dirty: bool,
}

impl std::fmt::Debug for Console {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Console")
            .field("lines", &self.lines.len())
            .field("history", &self.history.len())
            .field("min_level", &self.min_level)
            .finish_non_exhaustive()
    }
}

impl Console {
    /// Creates a console over `host`. Existing logs/diagnostics are included on first
    /// [`Console::sync`].
    #[must_use]
    pub fn new(host: Arc<ScriptHost>) -> Self {
        Self::with_capacity(host, DEFAULT_LINE_CAPACITY, DEFAULT_HISTORY_CAPACITY)
    }

    /// Creates a console with explicit line and history capacities (minimum 1).
    #[must_use]
    pub fn with_capacity(
        host: Arc<ScriptHost>,
        line_capacity: usize,
        history_capacity: usize,
    ) -> Self {
        Self {
            host,
            ids: None,
            explorer: None,
            native_perf: None,
            action_marks: None,
            lines: VecDeque::new(),
            line_bytes: 0,
            capacity: line_capacity.max(1),
            dropped: 0,
            min_level: ConsoleLevel::Trace,
            text_filter: String::new(),
            log_cursor: 0,
            diag_cursor: 0,
            history: VecDeque::new(),
            history_capacity: history_capacity.max(1),
            history_pos: None,
            draft: String::new(),
            dirty: true,
        }
    }

    /// Sets the provider backing the `ids` command.
    #[must_use]
    pub fn with_id_source(mut self, ids: Arc<dyn IdSource>) -> Self {
        self.ids = Some(ids);
        self
    }

    /// Sets where `perf` gets its native plugin rows from.
    #[must_use]
    pub fn with_native_perf(mut self, source: NativePerfSource) -> Self {
        self.native_perf = Some(source);
        self
    }

    /// Sets the explorer behind `types`, `type`, `inspect` (and `ids`, which then shows
    /// each ID's kind and source).
    #[must_use]
    pub fn with_explorer(mut self, explorer: Arc<dyn Explorer>) -> Self {
        self.explorer = Some(explorer);
        self
    }

    /// Attaches an [`ActionMarkController`] backing the `mark` command (`F-73`).
    #[must_use]
    pub fn with_action_marks(mut self, controller: Arc<Mutex<ActionMarkController>>) -> Self {
        self.action_marks = Some(controller);
        self
    }

    /// Replaces or attaches the [`ActionMarkController`] at runtime.
    pub fn set_action_marks(&mut self, controller: Option<Arc<Mutex<ActionMarkController>>>) {
        self.action_marks = controller;
    }

    /// Sets the minimum level shown for log and diagnostic lines.
    pub fn set_min_level(&mut self, level: ConsoleLevel) {
        self.min_level = level;
        self.dirty = true;
    }

    /// Sets the case-insensitive substring filter (empty disables it).
    pub fn set_text_filter(&mut self, filter: &str) {
        self.text_filter = filter.to_owned();
        self.dirty = true;
    }

    /// Appends a line directly (used for host-side messages).
    pub fn push_line(&mut self, kind: LineKind, source: &str, text: &str) {
        for part in text.lines() {
            self.push_one(ConsoleLine {
                kind,
                source: source.to_owned(),
                text: part.to_owned(),
            });
        }
        if text.is_empty() {
            self.push_one(ConsoleLine {
                kind,
                source: source.to_owned(),
                text: String::new(),
            });
        }
    }

    fn push_one(&mut self, line: ConsoleLine) {
        let line = ConsoleLine {
            text: clip_string(line.text, MAX_CONSOLE_LINE_BYTES),
            ..line
        };
        self.line_bytes += line.text_bytes();
        self.lines.push_back(line);
        while self.lines.len() > self.capacity || self.line_bytes > MAX_CONSOLE_TEXT_BYTES {
            let Some(old) = self.lines.pop_front() else {
                break;
            };
            self.line_bytes -= old.text_bytes();
            self.dropped += 1;
        }
        self.dirty = true;
    }

    /// Pulls log entries and diagnostics recorded by the host since the last sync.
    ///
    /// Diagnostics are read by sequence number, so new ones are never skipped even if
    /// another consumer drains the host's diagnostics in between.
    pub fn sync(&mut self) {
        let logs = self.host.logs_batch(self.log_cursor);
        self.note_missed(logs.missed, "log line(s)");
        for entry in &logs.entries {
            let level = ConsoleLevel::parse(entry.level).unwrap_or(ConsoleLevel::Info);
            self.push_line(LineKind::Log(level), &entry.mod_id, &entry.message);
        }
        self.log_cursor = logs.next;

        let diags = self.host.diagnostics_batch(self.diag_cursor);
        self.note_missed(diags.missed, "problem report(s)");
        for d in &diags.entries {
            let (level, text) = format_diagnostic(d);
            self.push_line(LineKind::Diagnostic(level), d.code.as_str(), &text);
        }
        self.diag_cursor = diags.next;
    }

    /// Says how many host entries were gone before the console read them.
    fn note_missed(&mut self, missed: u64, what: &str) {
        if missed > 0 {
            self.push_line(
                LineKind::Log(ConsoleLevel::Warn),
                "console",
                &format!("{missed} earlier {what} are no longer in memory; see FableExtMods/_runtime/logs/fablex.log"),
            );
        }
    }

    fn line_visible(&self, line: &ConsoleLine) -> bool {
        if let Some(level) = line.kind.level() {
            if level < self.min_level {
                return false;
            }
        }
        if self.text_filter.is_empty() {
            return true;
        }
        let needle = self.text_filter.to_lowercase();
        line.rendered().to_lowercase().contains(&needle)
    }

    /// Builds the render snapshot and clears the "new lines" flag.
    pub fn view(&mut self) -> ConsoleView {
        let lines: Vec<ViewLine> = self
            .lines
            .iter()
            .filter(|l| self.line_visible(l))
            .map(|l| ViewLine {
                text: l.rendered(),
                color: l.kind.color(),
            })
            .collect();
        let hidden_count = self.lines.len() - lines.len();
        let scroll_to_bottom = std::mem::take(&mut self.dirty);
        ConsoleView {
            lines,
            prompt: "> ",
            min_level: self.min_level,
            text_filter: self.text_filter.clone(),
            hidden_count,
            dropped_count: self.dropped,
            scroll_to_bottom,
        }
    }

    /// `true` when lines or filters changed since the last [`Console::view`].
    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Returns the number of stored (unfiltered) lines.
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    /// Returns the history, oldest first.
    #[must_use]
    pub fn history(&self) -> Vec<String> {
        self.history.iter().cloned().collect()
    }

    /// Moves to the previous (older) history entry. `current` is the text currently in
    /// the input box; it is remembered as a draft when navigation starts.
    pub fn history_prev(&mut self, current: &str) -> Option<String> {
        if self.history.is_empty() {
            return None;
        }
        let pos = match self.history_pos {
            None => {
                self.draft = current.to_owned();
                self.history.len() - 1
            }
            Some(0) => 0,
            Some(p) => p - 1,
        };
        self.history_pos = Some(pos);
        self.history.get(pos).cloned()
    }

    /// Moves to the next (newer) history entry; past the newest, returns the draft.
    pub fn history_next(&mut self) -> Option<String> {
        let pos = self.history_pos?;
        if pos + 1 < self.history.len() {
            self.history_pos = Some(pos + 1);
            self.history.get(pos + 1).cloned()
        } else {
            self.history_pos = None;
            Some(std::mem::take(&mut self.draft))
        }
    }

    /// Loads previously saved console command history from `path` (one command per line).
    pub fn load_history_file(&mut self, path: &std::path::Path) {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return;
        };
        for line in raw.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() && trimmed.len() <= MAX_INPUT_BYTES {
                self.remember(trimmed);
            }
        }
    }

    /// Atomically saves the current console command history to `path` (one command per line).
    pub fn save_history_file(&self, path: &std::path::Path) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut buf = String::new();
        for line in &self.history {
            let clean = line.replace(['\r', '\n'], " ");
            if !clean.trim().is_empty() {
                buf.push_str(clean.trim());
                buf.push('\n');
            }
        }
        let tmp = path.with_extension("txt.tmp");
        if std::fs::write(&tmp, buf.as_bytes()).is_ok() && std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::write(path, buf.as_bytes());
            let _ = std::fs::remove_file(&tmp);
        }
    }

    /// Computes a Tab-completion replacement for `input` (commands, `fablex.*` namespaces,
    /// and loaded `mod_id`s for `reload`/`run`), returning `None` when nothing matches.
    #[must_use]
    pub fn complete(&self, input: &str) -> Option<String> {
        const COMMANDS: &[(&str, bool)] = &[
            ("actor", true),
            ("clear", false),
            ("help", false),
            ("hooks", false),
            ("ids", true),
            ("inspect", true),
            ("lua", true),
            ("mark", true),
            ("mods", false),
            ("perf", false),
            ("reload", true),
            ("run", true),
            ("trace", true),
            ("type", true),
            ("types", true),
        ];
        const LUA_PREFIXES: &[&str] = &[
            "fablex.act.",
            "fablex.addr.",
            "fablex.config.",
            "fablex.content.",
            "fablex.contracts.",
            "fablex.cosave.",
            "fablex.events.",
            "fablex.interop.",
            "fablex.leases.",
            "fablex.log.",
            "fablex.morphs.",
            "fablex.pipelines.",
            "fablex.quests.",
            "fablex.spatial.",
            "fablex.ui.",
        ];

        let trimmed = input.trim_start();
        if trimmed.is_empty() {
            return None;
        }
        if let Some((cmd, rest)) = trimmed.split_once(char::is_whitespace) {
            if matches!(cmd, "reload" | "run") && !rest.trim_start().contains(char::is_whitespace) {
                let prefix = rest.trim_start();
                let mut candidates: Vec<String> = self
                    .host
                    .loaded_mod_ids()
                    .into_iter()
                    .filter(|id| id.starts_with(prefix))
                    .collect();
                candidates.sort();
                let completed = common_completion(&candidates)?;
                let suffix = if candidates.len() == 1 && cmd == "run" {
                    " "
                } else {
                    ""
                };
                return Some(format!("{cmd} {completed}{suffix}"));
            }
            return None;
        }

        if trimmed.starts_with("fablex.") {
            let candidates: Vec<String> = LUA_PREFIXES
                .iter()
                .filter(|p| p.starts_with(trimmed))
                .map(|s| (*s).to_owned())
                .collect();
            return common_completion(&candidates);
        }

        let matches: Vec<(&str, bool)> = COMMANDS
            .iter()
            .copied()
            .filter(|(c, _)| c.starts_with(trimmed))
            .collect();
        if matches.is_empty() {
            return None;
        }
        if matches.len() == 1 {
            let (name, takes_arg) = matches[0];
            return Some(if takes_arg {
                format!("{name} ")
            } else {
                name.to_owned()
            });
        }
        let names: Vec<String> = matches.iter().map(|(c, _)| (*c).to_owned()).collect();
        common_completion(&names)
    }

    fn remember(&mut self, input: &str) {
        self.history_pos = None;
        self.draft.clear();
        if self.history.back().map(String::as_str) == Some(input) {
            return;
        }
        if self.history.len() >= self.history_capacity {
            self.history.pop_front();
        }
        self.history.push_back(input.to_owned());
    }

    /// Submits an input line: echoes it, records history, runs the command or Lua, and
    /// appends the output plus any new host logs/diagnostics. Blank input is ignored.
    pub fn submit(&mut self, input: &str) {
        let input = input.trim();
        if input.is_empty() {
            return;
        }
        if input.len() > MAX_INPUT_BYTES {
            self.push_line(
                LineKind::Output,
                "",
                &format!("error: input exceeds {MAX_INPUT_BYTES} bytes"),
            );
            return;
        }
        self.remember(input);
        self.push_line(LineKind::Input, "", &format!("> {input}"));

        let (cmd, rest) = split_word(input);
        match cmd {
            "help" => self.cmd_help(),
            "mods" => self.cmd_mods(),
            "perf" => self.cmd_perf(),
            "hooks" => self.cmd_hooks(),
            "ids" => self.cmd_ids(rest),
            "types" => self.cmd_types(rest),
            "type" => self.cmd_type(rest),
            "inspect" => self.cmd_inspect(rest),
            "actor" => self.cmd_actor(rest),
            "trace" => self.cmd_trace(rest),
            "mark" => self.cmd_mark(rest),
            "clear" => {
                self.lines.clear();
                self.line_bytes = 0;
                self.dirty = true;
                // Skip already-recorded host output so it does not reappear.
                self.log_cursor = self.host.logs_since(u64::MAX).1;
                self.diag_cursor = self.host.diagnostics_since(u64::MAX).1;
                return;
            }
            "lua" => self.run_console_lua(rest),
            "reload" => self.cmd_reload(rest),
            "run" => {
                let (mod_id, code) = split_word(rest);
                if mod_id.is_empty() || code.is_empty() {
                    self.out_error("usage: run <mod_id> <code>");
                } else {
                    self.run_in(mod_id, code);
                }
            }
            _ => self.run_console_lua(input),
        }
        self.sync();
    }

    fn out(&mut self, text: &str) {
        self.push_line(LineKind::Output, "", text);
    }

    fn out_error(&mut self, text: &str) {
        self.push_line(LineKind::Diagnostic(ConsoleLevel::Error), "", text);
    }

    fn cmd_help(&mut self) {
        self.out("help                  show this help");
        self.out("mods                  list loaded mods and quarantine state");
        self.out("ids [filter]          list address library IDs and their state");
        self.out("types [filter]        list game types found through RTTI");
        self.out("type <name>           show a type's bases, vtable, fields, IDs, instances");
        self.out("inspect <0xaddr|id>   show a live object (read-only)");
        self.out("perf                  show each Lua mod's time per frame, slowest first");
        self.out(
            "hooks                 show which game threads call the functions that Lua mods hook",
        );
        self.out("actor list            list loaded actors (handle, template)");
        self.out("actor explain <who>   say which mod and rule set an actor's body and more (who: player or a handle)");
        self.out("trace <seam> [count]  trace a value pipeline seam and print recent evaluations");
        self.out(
            "mark <action|press|stop|status|list>  record action-mark trials for Sledgehammer",
        );
        self.out(
            "reload <mod_id>       reload a Lua mod from disk (also brings back a quarantined mod)",
        );
        self.out("clear                 clear the console");
        self.out("lua <code>            run Lua in the console VM (plain input does too)");
        self.out("run <mod_id> <code>   run Lua inside a mod's VM (errors count against that mod)");
    }

    fn cmd_mark(&mut self, rest: &str) {
        let Some(ctrl) = self.action_marks.clone() else {
            self.out_error(
                "action marks are not enabled in this session (configure run-directions and dev session)",
            );
            return;
        };
        let (sub, _) = split_word(rest);
        let frame = u64::from(fablex_bridge_api::breadcrumbs::current_frame());
        let mut guard = ctrl.lock().unwrap_or_else(|e| e.into_inner());
        match sub {
            "" | "status" => {
                let s = guard.status();
                drop(guard);
                self.out(&format!("mark: {s}"));
            }
            "list" => {
                let actions = guard.valid_actions();
                drop(guard);
                if actions.is_empty() {
                    self.out("no markable actions listed in run-directions");
                } else {
                    self.out(&format!("markable actions: {}", actions.join(", ")));
                }
            }
            "press" => {
                let res = guard.press_key(frame);
                drop(guard);
                match res {
                    Ok(msg) => self.out(&msg),
                    Err(e) => self.out_error(&e),
                }
            }
            "stop" => {
                let msg = guard.stop();
                drop(guard);
                self.out(&msg);
            }
            action => {
                let res = guard.start(action, frame);
                drop(guard);
                match res {
                    Ok(msg) => self.out(&msg),
                    Err(e) => self.out_error(&e),
                }
            }
        }
    }

    fn cmd_trace(&mut self, rest: &str) {
        let (seam, arg) = split_word(rest);
        let pipelines = Arc::clone(self.host.pipelines());
        if seam.is_empty() {
            let seams = pipelines.known_seams();
            if seams.is_empty() {
                self.out("no known pipeline seams");
                return;
            }
            self.out("usage: trace <seam> [count|off]");
            for s in seams {
                let n = pipelines.count_for(&s);
                self.out(&format!("  {s}  ({n} handler(s))"));
            }
            return;
        }
        if !fablex_bridge_api::is_valid_seam_id(seam) {
            self.out_error(&format!(
                "invalid seam '{seam}' (expected lowercase dotted name like economy.price)"
            ));
            return;
        }
        if arg.eq_ignore_ascii_case("off") {
            pipelines.set_seam_traced(seam, false);
            self.out(&format!("pipeline tracing disabled for {seam}"));
            return;
        }
        let count = if arg.is_empty() || arg.eq_ignore_ascii_case("on") {
            10usize
        } else {
            match arg.parse::<usize>() {
                Ok(n) if n > 0 => n.min(fablex_scene::MAX_TRACES_PER_SEAM),
                _ => {
                    self.out_error("usage: trace <seam> [count|off]");
                    return;
                }
            }
        };
        pipelines.set_seam_traced(seam, true);
        let entries = pipelines.recent_traces(seam, count);
        if entries.is_empty() {
            self.out(&format!(
                "pipeline tracing enabled for {seam} (no evaluations recorded yet)"
            ));
            return;
        }
        for e in entries {
            self.out(&format!("#{} {seam}: {}", e.seq, e.chain));
        }
    }

    fn cmd_reload(&mut self, rest: &str) {
        let (mod_id, _) = split_word(rest);
        if mod_id.is_empty() {
            self.out_error("usage: reload <mod_id>  (mod ids: mods)");
            return;
        }
        match self.host.reload_mod(mod_id) {
            Ok(()) => self.out(&format!("reloaded {mod_id}")),
            Err(d) => {
                let (_, text) = format_diagnostic(&d);
                self.out_error(&format!("{}: {text}", d.code));
            }
        }
    }

    fn cmd_actor(&mut self, rest: &str) {
        let (sub, arg) = split_word(rest);
        let host = Arc::clone(&self.host);
        let Some(world) = host.engine_bridge().actor_world() else {
            self.out_error(
                "actors are not available on this game build yet (capability actors.events)",
            );
            return;
        };
        match sub {
            "list" => {
                let handles = world.loaded();
                if handles.is_empty() {
                    self.out("no actors loaded");
                }
                for h in handles.into_iter().take(200) {
                    if let Some(f) = world.facts(h) {
                        self.out(&format!(
                            "{:<12} {}  (id {})",
                            h.to_raw(),
                            f.template_id,
                            f.id
                        ));
                    }
                }
            }
            "explain" => {
                let handle = match arg {
                    "" | "player" => world.player(),
                    raw => raw
                        .parse::<u64>()
                        .ok()
                        .map(fablex_bridge_api::ActorHandle::from_raw),
                };
                let Some(handle) = handle else {
                    self.out_error("usage: actor explain player|<handle>  (handles: actor list)");
                    return;
                };
                let Some(info) = host.actor_explain(handle) else {
                    self.out_error(&format!("no loaded actor with handle {}", handle.to_raw()));
                    return;
                };
                for line in explain_lines(&info) {
                    self.out(&line);
                }
            }
            _ => self.out_error("usage: actor list | actor explain player|<handle>"),
        }
    }

    fn cmd_mods(&mut self) {
        let host = Arc::clone(&self.host);
        let mut ids: Vec<String> = host.loaded_mod_ids();
        ids.retain(|id| id != CONSOLE_MOD_ID);
        ids.sort();
        ids.dedup();
        if ids.is_empty() {
            self.out("no mods loaded");
        }
        for id in &ids {
            let status = match host.mod_status(id) {
                Some(ModVmStatus::Active) => "active",
                Some(ModVmStatus::Suspended) => "suspended",
                Some(ModVmStatus::Quarantined) => "quarantined",
                None => "unknown",
            };
            self.out(&format!("{id}  {status}"));
        }
        let q: Vec<String> = host
            .quarantined_mods()
            .into_iter()
            .filter(|id| id != CONSOLE_MOD_ID)
            .collect();
        if q.is_empty() {
            self.out("quarantined: none");
        } else {
            self.out(&format!("quarantined: {}", q.join(", ")));
        }
    }

    fn cmd_perf(&mut self) {
        let host = Arc::clone(&self.host);
        let settings = host.frame_settings();
        let stats: Vec<_> = host
            .frame_stats()
            .into_iter()
            .filter(|s| s.mod_id != CONSOLE_MOD_ID)
            .collect();
        self.out(&format!(
            "frame budget {:.2} ms shared, slow above {:.2} ms, throttling {}",
            settings.budget.as_secs_f64() * 1000.0,
            settings.slow_mod.as_secs_f64() * 1000.0,
            if settings.throttle_slow_mods {
                "on"
            } else {
                "off"
            }
        ));
        self.print_cosave_sizes(&host);
        if stats.is_empty() {
            self.out("no Lua mod has run per-frame work yet");
        } else {
            self.print_lua_perf(stats);
        }
        self.print_native_perf();
    }

    fn cmd_hooks(&mut self) {
        let rows = self.host.hook_call_stats();
        if rows.is_empty() {
            self.out("no hooked function has been called yet");
            return;
        }
        self.out("mod                      function                             calls  other threads  threads  skipped");
        for r in rows {
            let threads = if r.threads >= crate::hook_calls::MAX_COUNTED_THREADS {
                format!("{}+", r.threads)
            } else {
                r.threads.to_string()
            };
            self.out(&format!(
                "{:<24} {:<32} {:>9} {:>14} {:>8} {:>8}",
                r.mod_id, r.id, r.calls, r.other_thread_calls, threads, r.skipped
            ));
        }
        self.out("other threads = calls from outside the frame thread; skipped = calls that ran without the mod's hook, because other Lua code was running");
    }

    fn print_native_perf(&mut self) {
        let mut rows = self.native_perf.as_ref().map_or_else(Vec::new, |f| f());
        if rows.is_empty() {
            return;
        }
        rows.sort_by(|a, b| b.avg_ms.total_cmp(&a.avg_ms));
        self.out("native plugin             avg ms   last ms   peak ms  slowest call");
        for r in rows {
            let slowest = if r.slowest_call.is_empty() {
                "-".to_owned()
            } else {
                format!("{:.3} ms in {}", r.slowest_call_ms, r.slowest_call)
            };
            self.out(&format!(
                "{:<24} {:>7.3} {:>9.3} {:>9.3}  {}",
                r.mod_id, r.avg_ms, r.last_ms, r.peak_ms, slowest
            ));
        }
        self.out("a native plugin's own hooks are not included: the game calls those directly");
    }

    fn print_lua_perf(&mut self, stats: Vec<crate::frame::ModFrameStats>) {
        self.out("mod                       avg ms   last ms   peak ms   runs  late  over  every  timers  tasks  pauses   hooks");
        for st in stats {
            let hook_col = if st.hook_calls > 0 {
                format!(
                    "{} ({:.2}ms)",
                    st.hook_calls,
                    st.hook_time.as_secs_f64() * 1000.0
                )
            } else {
                "-".to_owned()
            };
            self.out(&format!(
                "{:<24} {:>7.3} {:>9.3} {:>9.3} {:>6} {:>5} {:>5} {:>6} {:>7} {:>6} {:>7}  {}",
                st.mod_id,
                st.avg_ms,
                st.last.as_secs_f64() * 1000.0,
                st.peak.as_secs_f64() * 1000.0,
                st.runs,
                st.deferred,
                st.overruns,
                st.interval,
                st.timers,
                st.tasks,
                st.task_pauses,
                hook_col
            ));
            if st.tick_calls + st.shared_tick_calls + st.tick_deferred + st.tick_throttled > 0 {
                self.out(&format!(
                    "  on_tick {} ({} errors, {:.3}s delivered)  shared tick {} ({} errors)",
                    st.tick_calls,
                    st.tick_errors,
                    st.tick_seconds,
                    st.shared_tick_calls,
                    st.shared_tick_errors
                ));
                self.out(&format!(
                    "  on_tick deferred {}  throttled {}  max wait {} frames / {:.3}s simulated",
                    st.tick_deferred,
                    st.tick_throttled,
                    st.max_tick_wait_frames,
                    st.max_tick_wait_seconds
                ));
            }
        }
        self.out("late = runs postponed by the shared budget; over = per-frame instruction overruns; every = runs every N frames; pauses = frames in which a long task was paused");
    }

    /// Per-mod co-save size, so a mod near its per-actor limit is easy to spot.
    fn print_cosave_sizes(&mut self, host: &ScriptHost) {
        let rows: Vec<(String, usize, usize, usize)> = {
            let store = host.cosave().lock().unwrap_or_else(|e| e.into_inner());
            store
                .mods_with_data()
                .into_iter()
                .map(|m| {
                    let actors = store.scoped(&m).map_or(0, |v| v.actor_ids().len());
                    let global = store.mod_global_bytes(&m);
                    let actor = store.mod_actor_bytes(&m);
                    (m, global, actor, actors)
                })
                .collect()
        };
        if rows.is_empty() {
            return;
        }
        let (limit, total_limit) = {
            let store = host.cosave().lock().unwrap_or_else(|e| e.into_inner());
            (store.actor_limits().bytes_per_mod, store.mod_total_limit())
        };
        self.out("co-save                   global KiB  actor KiB  actors  actor cap  total cap");
        for (m, global, actor, actors) in rows {
            self.out(&format!(
                "{:<24} {:>11.1} {:>10.1} {:>7} {:>8.0}% {:>9.0}%",
                m,
                global as f64 / 1024.0,
                actor as f64 / 1024.0,
                actors,
                actor as f64 * 100.0 / limit.max(1) as f64,
                (global + actor) as f64 * 100.0 / total_limit.max(1) as f64
            ));
        }
    }

    fn out_lines(&mut self, lines: Vec<String>) {
        let total = lines.len();
        for l in lines.iter().take(MAX_PRINT_LINES) {
            self.out(l);
        }
        if total > MAX_PRINT_LINES {
            self.out(&format!(
                "... {} more (narrow it with a filter)",
                total - MAX_PRINT_LINES
            ));
        }
    }

    fn explorer_or_error(&mut self) -> Option<Arc<dyn Explorer>> {
        let ex = self.explorer.clone();
        if ex.is_none() {
            self.out_error("the object explorer is not available in this runtime");
        }
        ex
    }

    fn cmd_types(&mut self, filter: &str) {
        let Some(ex) = self.explorer_or_error() else {
            return;
        };
        let types = ex.types(filter);
        if types.is_empty() {
            self.out(if ex.indexing() {
                "still indexing the game's types; try again in a moment"
            } else {
                "no matching types"
            });
            return;
        }
        self.out(&format!("{} types ({})", types.len(), ex.source_label()));
        self.out_lines(crate::explorer_text::type_lines(&types));
    }

    fn cmd_type(&mut self, name: &str) {
        if name.trim().is_empty() {
            self.out_error("usage: type <name>   (see `types` for names)");
            return;
        }
        let Some(ex) = self.explorer_or_error() else {
            return;
        };
        match ex.type_detail(name) {
            Some(d) => {
                let instances = ex.instances(&d.summary.name);
                self.out_lines(crate::explorer_text::type_detail_lines(&d, &instances));
            }
            None if ex.indexing() => {
                self.out("still indexing the game's types; try again in a moment");
            }
            None => self.out_error(&format!("no type named '{}'", name.trim())),
        }
    }

    fn cmd_inspect(&mut self, target: &str) {
        if target.trim().is_empty() {
            self.out_error("usage: inspect <0xaddress | data id such as world.player_singleton>");
            return;
        }
        let Some(ex) = self.explorer_or_error() else {
            return;
        };
        match ex.inspect(target) {
            Ok(v) => self.out_lines(crate::explorer_text::object_lines(&v)),
            Err(e) => self.out_error(&e),
        }
    }

    fn cmd_ids(&mut self, filter: &str) {
        if let Some(ex) = self.explorer.clone() {
            let ids = ex.ids(filter);
            if ids.is_empty() {
                self.out("no matching ids");
            } else {
                self.out_lines(crate::explorer_text::id_lines(&ids));
            }
            return;
        }
        let Some(src) = self.ids.clone() else {
            self.out_error("no ID source available");
            return;
        };
        let entries = src.list_ids(filter.trim());
        if entries.is_empty() {
            self.out("no matching ids");
            return;
        }
        for e in entries.iter().take(MAX_PRINT_LINES) {
            let status = match e.status {
                IdStatus::Resolved => "resolved",
                IdStatus::Unresolved => "unresolved",
            };
            let addr = e
                .address
                .map_or_else(|| "-".to_owned(), |a| format!("0x{a:X}"));
            self.out(&format!("{}  {status}  {addr}", e.name));
        }
        if entries.len() > MAX_PRINT_LINES {
            self.out(&format!("... {} more", entries.len() - MAX_PRINT_LINES));
        }
    }

    fn run_console_lua(&mut self, code: &str) {
        if code.trim().is_empty() {
            self.out_error("usage: lua <code>");
            return;
        }
        if self.host.mod_status(CONSOLE_MOD_ID) != Some(ModVmStatus::Active) {
            if let Err(d) = self
                .host
                .load_inline_mod(CONSOLE_MOD_ID, "console.lua", "", None, None)
            {
                let (_, text) = format_diagnostic(&d);
                self.out_error(&text);
                return;
            }
        }
        self.run_in(CONSOLE_MOD_ID, code);
    }

    fn run_in(&mut self, mod_id: &str, code: &str) {
        match self.host.exec_in_mod(mod_id, "console", code) {
            Ok(value) => {
                let text = pretty_print(&value);
                self.out(&text);
            }
            Err(d) => {
                let (_, text) = format_diagnostic(&d);
                self.out_error(&format!("{}: {text}", d.code));
            }
        }
    }
}

fn split_word(s: &str) -> (&str, &str) {
    let s = s.trim_start();
    match s.split_once(char::is_whitespace) {
        Some((w, rest)) => (w, rest.trim_start()),
        None => (s, ""),
    }
}

fn common_completion(candidates: &[String]) -> Option<String> {
    let first = candidates.first()?;
    let mut prefix = first.as_str();
    for c in &candidates[1..] {
        let len = prefix
            .char_indices()
            .zip(c.chars())
            .take_while(|((_, a), b)| a == b)
            .last()
            .map_or(0, |((idx, ch), _)| idx + ch.len_utf8());
        prefix = &prefix[..len];
        if prefix.is_empty() {
            return None;
        }
    }
    Some(prefix.to_owned())
}

/// Human-readable lines for `actor explain` (sections for registries that do not exist yet
/// are absent).
#[must_use]
pub fn explain_lines(info: &JsonValue) -> Vec<String> {
    let s = |v: &JsonValue| match v {
        JsonValue::String(s) => s.clone(),
        JsonValue::Null => String::new(),
        other => other.to_string(),
    };
    let mut out = vec![format!(
        "actor {} (id {}), template {}",
        s(&info["handle"]),
        s(&info["id"]),
        s(&info["template"])
    )];
    let f = &info["facts"];
    out.push(format!(
        "  facts: body_type={} species={} faction={} age_class={} area={}",
        s(&f["body_type"]),
        s(&f["species"]),
        s(&f["faction"]),
        s(&f["age_class"]),
        s(&f["area"])
    ));
    if let Some(tags) = info["tags"].as_array() {
        let names: Vec<String> = tags.iter().map(s).collect();
        out.push(format!("  tags: {}", names.join(", ")));
    }
    if let Some(eq) = info["equipment"].as_array() {
        for e in eq {
            out.push(format!("  wears {} in {}", s(&e["item"]), s(&e["slot"])));
        }
    }
    if !info["excluded_by"].is_null() {
        out.push(format!(
            "  excluded by the user's exclusion list ({}) [FX-I613]",
            s(&info["excluded_by"])
        ));
    }
    let body = &info["body"];
    if !body.is_null() {
        let value = body["value"].as_str().unwrap_or("vanilla");
        let mut line = format!("  body: {value}");
        if let Some(m) = body["source_mod"].as_str() {
            line.push_str(&format!("  mod {m}"));
        }
        if let Some(r) = body["rule_id"].as_str() {
            line.push_str(&format!("  rule {r}"));
        }
        out.push(line);
        out.push(format!("    why: {}", s(&body["reason"])));
        if let Some(code) = body["code"].as_str() {
            out.push(format!("    code: {code} (fablex explain {code})"));
        }
        for l in body["losers"].as_array().into_iter().flatten() {
            let what = l["rule_id"]
                .as_str()
                .map(|r| format!("rule {r}"))
                .or_else(|| l["value"].as_str().map(|v| format!("assignment {v}")))
                .unwrap_or_default();
            out.push(format!(
                "    lost: {what} ({}) - {}",
                s(&l["mod_id"]),
                s(&l["why"])
            ));
        }
    }
    if info["pending_writes"].as_u64().unwrap_or(0) > 0 {
        out.push(format!(
            "  pending writes: {} (applied at the next model build)",
            s(&info["pending_writes"])
        ));
    }
    for l in info["leases"].as_array().into_iter().flatten() {
        let mut line = format!("  lease: {} held by {}", s(&l["kind"]), s(&l["holder"]));
        if let Some(k) = l["key"].as_str() {
            line.push_str(&format!(" [{k}]"));
        }
        if let Some(t) = l["tag"].as_str().filter(|t| !t.is_empty()) {
            line.push_str(&format!(" ({t})"));
        }
        line.push_str(&format!(", priority {}", s(&l["priority"])));
        if let Some(i) = l["intent"].as_str() {
            line.push_str(&format!(", intent {i}"));
        }
        out.push(line);
    }
    if let Some(morphs) = info["morphs"].as_object() {
        for (channel, m) in morphs {
            let parts: Vec<String> = m["contributions"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|c| {
                    let moving = c["seconds_left"].as_f64().unwrap_or(0.0);
                    let mut p =
                        format!("{} {:.3}", s(&c["mod"]), c["value"].as_f64().unwrap_or(0.0));
                    if moving > 0.0 {
                        p.push_str(&format!(
                            " -> {:.3} in {moving:.1} s",
                            c["target"].as_f64().unwrap_or(0.0)
                        ));
                    }
                    p
                })
                .collect();
            let mut line = format!(
                "  morph: {channel} = {:.3}",
                m["value"].as_f64().unwrap_or(0.0)
            );
            if let Some(b) = m["body"].as_object() {
                line.push_str(&format!(
                    " (body {} {:.3})",
                    b.get("package").and_then(|v| v.as_str()).unwrap_or("?"),
                    b.get("value")
                        .and_then(serde_json::Value::as_f64)
                        .unwrap_or(0.0)
                ));
            }
            if !parts.is_empty() {
                line.push_str(&format!(" from {}", parts.join(", ")));
            }
            if m["clamped"].as_bool() == Some(true) {
                line.push_str(" [clamped]");
            }
            out.push(line);
        }
    }
    out
}

/// Formats a diagnostic as a single line plus its mapped level.
#[must_use]
pub fn format_diagnostic(d: &Diagnostic) -> (ConsoleLevel, String) {
    let level = match d.severity {
        Severity::Error => ConsoleLevel::Error,
        Severity::Warning => ConsoleLevel::Warn,
        Severity::Info => ConsoleLevel::Info,
    };
    let mut text = d.what.clone();
    if !d.why.is_empty() {
        let _ = write!(text, " - {}", d.why.replace('\n', " "));
    }
    if let Some(loc) = &d.location {
        let _ = write!(text, " ({loc})");
    }
    if !d.how_to_fix.is_empty() {
        let _ = write!(text, " Fix: {}", d.how_to_fix.replace('\n', " "));
    }
    (level, text.replace('\n', " "))
}

/// Pretty-prints a JSON value with bounded depth, width, string length, and line count.
#[must_use]
pub fn pretty_print(value: &JsonValue) -> String {
    let mut lines = Vec::new();
    print_value(value, 0, 0, &mut lines, String::new());
    if lines.len() > MAX_PRINT_LINES {
        let extra = lines.len() - MAX_PRINT_LINES;
        lines.truncate(MAX_PRINT_LINES);
        lines.push(format!("... {extra} more lines"));
    }
    lines.join("\n")
}

fn scalar(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "nil".to_owned(),
        JsonValue::String(s) => {
            let mut t: String = s.chars().take(MAX_PRINT_STRING).collect();
            if s.chars().count() > MAX_PRINT_STRING {
                t.push_str("...");
            }
            format!("{:?}", t)
        }
        other => other.to_string(),
    }
}

fn print_value(
    value: &JsonValue,
    depth: usize,
    indent: usize,
    out: &mut Vec<String>,
    prefix: String,
) {
    if out.len() > MAX_PRINT_LINES {
        return;
    }
    let pad = "  ".repeat(indent);
    match value {
        JsonValue::Array(items) if items.is_empty() => out.push(format!("{pad}{prefix}{{}}")),
        JsonValue::Object(map) if map.is_empty() => out.push(format!("{pad}{prefix}{{}}")),
        JsonValue::Array(_) | JsonValue::Object(_) if depth >= MAX_PRINT_DEPTH => {
            out.push(format!("{pad}{prefix}{{...}}"));
        }
        JsonValue::Array(items) => {
            out.push(format!("{pad}{prefix}{{"));
            for (i, item) in items.iter().take(MAX_PRINT_ITEMS).enumerate() {
                print_value(item, depth + 1, indent + 1, out, format!("[{}] = ", i + 1));
            }
            if items.len() > MAX_PRINT_ITEMS {
                out.push(format!("{pad}  ... {} more", items.len() - MAX_PRINT_ITEMS));
            }
            out.push(format!("{pad}}}"));
        }
        JsonValue::Object(map) => {
            out.push(format!("{pad}{prefix}{{"));
            for (k, v) in map.iter().take(MAX_PRINT_ITEMS) {
                print_value(v, depth + 1, indent + 1, out, format!("{k} = "));
            }
            if map.len() > MAX_PRINT_ITEMS {
                out.push(format!("{pad}  ... {} more", map.len() - MAX_PRINT_ITEMS));
            }
            out.push(format!("{pad}}}"));
        }
        other => out.push(format!("{pad}{prefix}{}", scalar(other))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeIds;
    impl IdSource for FakeIds {
        fn list_ids(&self, filter: &str) -> Vec<IdEntry> {
            let all = [
                ("item.sword", IdStatus::Resolved, Some(0x1000)),
                ("item.shield", IdStatus::Unresolved, None),
                ("npc.smith", IdStatus::Resolved, Some(0xBEEF)),
            ];
            all.iter()
                .filter(|(n, _, _)| n.contains(&filter.to_lowercase()))
                .map(|(n, s, a)| IdEntry {
                    name: (*n).to_owned(),
                    status: *s,
                    address: *a,
                })
                .collect()
        }
    }

    fn console() -> Console {
        Console::new(Arc::new(ScriptHost::with_mock_bridge()))
    }

    fn texts(c: &mut Console) -> Vec<String> {
        c.view().lines.into_iter().map(|l| l.text).collect()
    }

    #[test]
    fn plain_input_runs_lua_and_prints() {
        let mut c = console();
        c.submit("1 + 2");
        let t = texts(&mut c);
        assert_eq!(t, vec!["> 1 + 2", "3"]);
    }

    #[test]
    fn lua_table_pretty_printed() {
        let mut c = console();
        c.submit("return {a = 1, b = {1, 2}}");
        let t = texts(&mut c).join("\n");
        assert!(t.contains("a = 1"), "{t}");
        assert!(t.contains("[2] = 2"), "{t}");
    }

    #[test]
    fn lua_error_prints_diagnostic_and_reboots_console_vm() {
        let mut c = console();
        c.submit("error('boom')");
        let v = c.view();
        assert!(v
            .lines
            .iter()
            .any(|l| l.color == ColorHint::Error && l.text.contains("FX-E401")));
        // Next line works again.
        c.submit("40 + 2");
        assert_eq!(texts(&mut c).last().unwrap(), "42");
    }

    #[test]
    fn console_state_persists_between_lines() {
        let mut c = console();
        c.submit("x = 5");
        c.submit("x * 2");
        assert_eq!(texts(&mut c).last().unwrap(), "10");
    }

    #[test]
    fn run_in_specific_mod() {
        let host = Arc::new(ScriptHost::with_mock_bridge());
        host.load_inline_mod("alpha-mod", "m.lua", "answer = 41", None, None)
            .unwrap();
        let mut c = Console::new(Arc::clone(&host));
        c.submit("run alpha-mod answer + 1");
        assert_eq!(texts(&mut c).last().unwrap(), "42");
        c.submit("run missing-mod 1");
        assert!(texts(&mut c).last().unwrap().contains("No loaded Lua VM"));
        c.submit("run alpha-mod");
        assert!(texts(&mut c).last().unwrap().contains("usage: run"));
    }

    #[test]
    fn reload_command_restarts_a_mod() {
        let host = Arc::new(ScriptHost::with_mock_bridge());
        host.load_inline_mod("alpha-mod", "m.lua", "answer = 41", None, None)
            .unwrap();
        let mut c = Console::new(Arc::clone(&host));
        c.submit("run alpha-mod answer = 99");
        c.submit("run alpha-mod answer");
        assert_eq!(texts(&mut c).last().unwrap(), "99");
        c.submit("reload alpha-mod");
        assert_eq!(texts(&mut c).last().unwrap(), "reloaded alpha-mod");
        c.submit("run alpha-mod answer");
        assert_eq!(texts(&mut c).last().unwrap(), "41", "fresh VM after reload");
        c.submit("reload");
        assert!(texts(&mut c).last().unwrap().contains("usage: reload"));
        c.submit("reload nope");
        assert!(texts(&mut c).join("\n").contains("FX-E401"));
    }

    #[test]
    fn instruction_quota_is_enforced() {
        let host = Arc::new(ScriptHost::with_mock_bridge());
        let mut c = Console::new(Arc::clone(&host));
        c.submit("while true do end");
        let t = texts(&mut c).join("\n");
        assert!(t.contains("FX-E402"), "{t}");
    }

    #[test]
    fn mods_lists_status_and_hides_console_vm() {
        let host = Arc::new(ScriptHost::with_mock_bridge());
        host.load_inline_mod("alpha-mod", "m.lua", "x = 1", None, None)
            .unwrap();
        let _ = host.load_inline_mod("bad-mod", "m.lua", "error('x')", None, None);
        let mut c = Console::new(Arc::clone(&host));
        c.submit("1");
        c.submit("mods");
        let t = texts(&mut c).join("\n");
        assert!(t.contains("alpha-mod  active"), "{t}");
        assert!(t.contains("bad-mod  quarantined"), "{t}");
        assert!(t.contains("quarantined: bad-mod"), "{t}");
        assert!(!t.contains("fablex-console  "), "{t}");
    }

    #[test]
    fn ids_command_uses_provider() {
        let mut c = console().with_id_source(Arc::new(FakeIds));
        c.submit("ids");
        let t = texts(&mut c).join("\n");
        assert!(t.contains("item.sword  resolved  0x1000"), "{t}");
        assert!(t.contains("item.shield  unresolved  -"), "{t}");
        c.submit("ids smith");
        let t = texts(&mut c);
        assert_eq!(t.last().unwrap(), "npc.smith  resolved  0xBEEF");
        c.submit("ids zzz");
        assert_eq!(texts(&mut c).last().unwrap(), "no matching ids");
    }

    #[test]
    fn explorer_commands_on_the_mock_game() {
        let world = Arc::new(fablex_addrlib::MockWorld::new(0, 0));
        let ex = Arc::new(fablex_addrlib::mock_explorer(world));
        let mut c = console().with_explorer(ex);
        c.submit("types char");
        let t = texts(&mut c).join("\n");
        assert!(t.contains("2 types (mock game)"), "{t}");
        assert!(
            t.contains("game::PlayerCharacter  3 slots  5 fields  vtable 0x"),
            "{t}"
        );
        c.submit("type game::PlayerCharacter");
        let t = texts(&mut c).join("\n");
        assert!(t.contains("bases: game::Character -> game::Actor"), "{t}");
        assert!(
            t.contains("+0x130  f32  character.health  (from game::Character)"),
            "{t}"
        );
        assert!(t.contains("character.apply_damage"), "{t}");
        assert!(t.contains("instance 0x200000000 (via mock)"), "{t}");
        c.submit("inspect world.player_singleton");
        let t = texts(&mut c).join("\n");
        assert!(t.contains("0x200000000  game::PlayerCharacter"), "{t}");
        assert!(t.contains("+0x1A0  player.gold = 250"), "{t}");
        assert!(t.contains("vtable of game::PlayerCharacter"), "{t}");
        c.submit("ids gold");
        assert_eq!(
            texts(&mut c).last().unwrap(),
            "player.gold  field i32  resolved  +0x1A0  (scan)"
        );
        c.submit("type Nope");
        assert!(texts(&mut c)
            .last()
            .unwrap()
            .contains("no type named 'Nope'"));
        c.submit("inspect");
        assert!(texts(&mut c).last().unwrap().starts_with("usage: inspect"));
    }

    #[test]
    fn explorer_commands_without_explorer_say_so() {
        let mut c = console();
        c.submit("types");
        assert!(texts(&mut c).last().unwrap().contains("not available"));
    }

    #[test]
    fn ids_without_provider_errors() {
        let mut c = console();
        c.submit("ids");
        assert_eq!(texts(&mut c).last().unwrap(), "no ID source available");
    }

    #[test]
    fn help_and_clear() {
        let mut c = console();
        c.submit("help");
        assert!(texts(&mut c).join("\n").contains("run <mod_id> <code>"));
        c.submit("clear");
        assert_eq!(c.line_count(), 0);
        assert_eq!(c.history(), vec!["help", "clear"]);
    }

    #[test]
    fn logs_and_diagnostics_are_merged_once() {
        let host = Arc::new(ScriptHost::with_mock_bridge());
        host.load_inline_mod(
            "alpha-mod",
            "m.lua",
            "fablex.log.warn('careful')",
            None,
            None,
        )
        .unwrap();
        let _ = host.load_inline_mod("bad-mod", "m.lua", "error('x')", None, None);
        let mut c = Console::new(Arc::clone(&host));
        c.sync();
        c.sync();
        let v = c.view();
        let warns: Vec<_> = v
            .lines
            .iter()
            .filter(|l| l.text.contains("careful"))
            .collect();
        assert_eq!(warns.len(), 1);
        assert_eq!(warns[0].color, ColorHint::Warn);
        assert_eq!(warns[0].text, "[alpha-mod] careful");
        assert!(v.lines.iter().any(|l| l.text.starts_with("[FX-E401]")));
    }

    #[test]
    fn clear_does_not_replay_old_logs() {
        let host = Arc::new(ScriptHost::with_mock_bridge());
        host.load_inline_mod("alpha-mod", "m.lua", "fablex.log.info('hi')", None, None)
            .unwrap();
        let mut c = Console::new(Arc::clone(&host));
        c.sync();
        c.submit("clear");
        c.submit("1");
        assert!(!texts(&mut c).iter().any(|t| t.contains("hi")));
    }

    #[test]
    fn a_few_huge_messages_stay_within_the_byte_limits() {
        let host = Arc::new(ScriptHost::with_mock_bridge());
        host.load_inline_mod(
            "loud",
            "m.lua",
            "local big = string.rep('\u{e9}', 100000)\nfor i = 1, 400 do fablex.log.info(big) end\nfablex.log.info('last words')",
            None,
            None,
        )
        .unwrap();
        let logs = host.logs_batch(0);
        let held: usize = logs.entries.iter().map(|l| l.message.len()).sum();
        assert!(held <= crate::MAX_CONSOLE_LOG_BYTES, "{held}");
        assert_eq!(logs.missed + logs.entries.len() as u64, 401);
        assert!(logs.missed > 0);

        let mut c = Console::new(Arc::clone(&host));
        c.sync();
        assert!(c.line_bytes <= MAX_CONSOLE_TEXT_BYTES);
        let shown = texts(&mut c);
        assert!(shown.last().is_some_and(|t| t.contains("last words")));
        assert!(shown.iter().any(|t| t.contains("more bytes cut")));

        // Clearing does not bring the retained lines back, even after some rolled off.
        c.submit("clear");
        c.sync();
        assert_eq!(c.line_count(), 0);
        assert_eq!(c.line_bytes, 0);
    }

    #[test]
    fn a_reader_that_fell_behind_is_told() {
        let host = Arc::new(ScriptHost::with_mock_bridge());
        host.load_inline_mod(
            "busy",
            "m.lua",
            "for i = 1, 5000 do fablex.log.info('n' .. i) end",
            None,
            None,
        )
        .unwrap();
        let mut c = Console::with_capacity(host, 10_000, 10);
        c.sync();
        assert!(texts(&mut c)[0].contains("904 earlier log line(s)"));
    }

    #[test]
    fn a_huge_script_error_keeps_a_readable_diagnostic() {
        let host = ScriptHost::with_mock_bridge();
        let _ = host.load_inline_mod(
            "bad-mod",
            "m.lua",
            "error(string.rep('\u{e9}', 500000))",
            None,
            None,
        );
        let diags = host.diagnostics();
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code.as_str(), "FX-E401");
        assert_eq!(diags[0].mods, ["bad-mod"]);
        assert!(diags[0].why.len() <= crate::MAX_DIAGNOSTIC_FIELD_BYTES);
        assert!(!diags[0].how_to_fix.is_empty());
    }

    #[test]
    fn drained_diagnostics_reset_cursor() {
        let host = Arc::new(ScriptHost::with_mock_bridge());
        let _ = host.load_inline_mod("bad-mod", "m.lua", "error('x')", None, None);
        let mut c = Console::new(Arc::clone(&host));
        c.sync();
        let _ = host.take_diagnostics();
        c.sync();
        let _ = host.load_inline_mod("bad2-mod", "m.lua", "error('y')", None, None);
        c.sync();
        assert!(texts(&mut c)
            .iter()
            .any(|t| t.contains("bad2-mod") || t.contains("FX-E401")));
    }

    #[test]
    fn drain_then_more_new_diagnostics_than_cursor_skips_none() {
        let host = Arc::new(ScriptHost::with_mock_bridge());
        for i in 0..3 {
            let _ = host.load_inline_mod(&format!("old{i}-mod"), "m.lua", "error('x')", None, None);
        }
        let mut c = Console::new(Arc::clone(&host));
        c.sync();
        let _ = host.take_diagnostics();
        for i in 0..4 {
            let _ = host.load_inline_mod(&format!("new{i}-mod"), "m.lua", "error('y')", None, None);
        }
        c.sync();
        let all = texts(&mut c);
        for i in 0..4 {
            assert!(
                all.iter().any(|t| t.contains(&format!("new{i}-mod"))),
                "diagnostic for new{i}-mod was skipped"
            );
        }
    }

    #[test]
    fn level_and_text_filters() {
        let mut c = console();
        c.push_line(LineKind::Log(ConsoleLevel::Debug), "m", "dbg line");
        c.push_line(LineKind::Log(ConsoleLevel::Error), "m", "err line");
        c.push_line(LineKind::Output, "", "result line");
        c.set_min_level(ConsoleLevel::Warn);
        let v = c.view();
        assert_eq!(v.hidden_count, 1);
        assert_eq!(v.lines.len(), 2);
        c.set_text_filter("ERR");
        let v = c.view();
        assert_eq!(v.lines.len(), 1);
        assert_eq!(v.lines[0].text, "[m] err line");
        assert_eq!(v.lines[0].color, ColorHint::Error);
        c.set_text_filter("");
        c.set_min_level(ConsoleLevel::Trace);
        assert_eq!(c.view().lines.len(), 3);
    }

    #[test]
    fn ring_buffer_is_bounded() {
        let host = Arc::new(ScriptHost::with_mock_bridge());
        let mut c = Console::with_capacity(host, 3, 10);
        for i in 0..5 {
            c.push_line(LineKind::Output, "", &format!("l{i}"));
        }
        let v = c.view();
        assert_eq!(
            v.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
            ["l2", "l3", "l4"]
        );
        assert_eq!(v.dropped_count, 2);
    }

    #[test]
    fn scroll_flag_clears_after_view() {
        let mut c = console();
        c.push_line(LineKind::Output, "", "a");
        assert!(c.view().scroll_to_bottom);
        assert!(!c.view().scroll_to_bottom);
    }

    #[test]
    fn history_navigation_with_draft() {
        let mut c = console();
        c.submit("1");
        c.submit("2");
        c.submit("2"); // consecutive duplicate not stored
        c.submit("   ");
        assert_eq!(c.history(), vec!["1", "2"]);
        assert_eq!(c.history_prev("dra").as_deref(), Some("2"));
        assert_eq!(c.history_prev("x").as_deref(), Some("1"));
        assert_eq!(c.history_prev("x").as_deref(), Some("1"));
        assert_eq!(c.history_next().as_deref(), Some("2"));
        assert_eq!(c.history_next().as_deref(), Some("dra"));
        assert_eq!(c.history_next(), None);
    }

    #[test]
    fn history_is_bounded_and_empty_prev_is_none() {
        let host = Arc::new(ScriptHost::with_mock_bridge());
        let mut c = Console::with_capacity(host, 100, 2);
        assert_eq!(c.history_prev(""), None);
        for s in ["1", "2", "3"] {
            c.submit(s);
        }
        assert_eq!(c.history(), vec!["2", "3"]);
    }

    #[test]
    fn oversized_input_rejected() {
        let mut c = console();
        c.submit(&"1".repeat(MAX_INPUT_BYTES + 1));
        assert!(texts(&mut c)[0].contains("exceeds"));
        assert!(c.history().is_empty());
    }

    #[test]
    fn multiline_output_is_split() {
        let mut c = console();
        c.push_line(LineKind::Output, "", "a\nb");
        assert_eq!(texts(&mut c), vec!["a", "b"]);
    }

    #[test]
    fn pretty_print_bounds() {
        use serde_json::json;
        assert_eq!(pretty_print(&json!(null)), "nil");
        assert_eq!(pretty_print(&json!("hi")), "\"hi\"");
        assert_eq!(pretty_print(&json!([])), "{}");
        let long = "x".repeat(500);
        assert!(pretty_print(&json!(long)).len() < 220);
        let deep = json!({"a": {"b": {"c": {"d": {"e": 1}}}}});
        assert!(pretty_print(&deep).contains("{...}"));
        let wide: Vec<i32> = (0..100).collect();
        let p = pretty_print(&json!(wide));
        assert!(p.contains("... 68 more"));
        let big: Vec<Vec<i32>> = (0..32).map(|_| (0..32).collect()).collect();
        let p = pretty_print(&json!(big));
        assert!(p.lines().count() <= MAX_PRINT_LINES + 1);
        assert!(p.contains("more lines"));
    }

    #[test]
    fn level_parse_and_ordering() {
        assert_eq!(ConsoleLevel::parse("WARN"), Some(ConsoleLevel::Warn));
        assert_eq!(ConsoleLevel::parse("nope"), None);
        assert!(ConsoleLevel::Error > ConsoleLevel::Info);
        assert_eq!(ConsoleLevel::Trace.as_str(), "trace");
    }

    #[test]
    fn lua_alias_command() {
        let mut c = console();
        c.submit("lua 6 * 7");
        assert_eq!(texts(&mut c).last().unwrap(), "42");
        c.submit("lua");
        assert!(texts(&mut c).last().unwrap().contains("usage: lua"));
    }

    #[test]
    fn perf_lists_native_plugins_slowest_first() {
        let row = |mod_id: &str, avg_ms, slowest_call: &str| NativePerfRow {
            mod_id: mod_id.to_owned(),
            avg_ms,
            last_ms: avg_ms,
            peak_ms: avg_ms,
            slowest_call_ms: avg_ms,
            slowest_call: slowest_call.to_owned(),
        };
        let mut c = console().with_native_perf(Arc::new(move || {
            vec![row("idle", 0.0, ""), row("busy", 3.0, "event weather")]
        }));
        c.submit("perf");
        let text: Vec<String> = c.view().lines.into_iter().map(|l| l.text).collect();
        let at = |s: &str| text.iter().position(|l| l.contains(s)).unwrap();
        assert!(at("busy") < at("idle"), "{text:?}");
        assert!(text[at("busy")].contains("3.000 ms in event weather"));
        assert!(text
            .iter()
            .any(|l| l.contains("own hooks are not included")));
    }
}
