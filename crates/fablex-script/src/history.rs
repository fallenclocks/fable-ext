//! Bounded history for `fablex.log.*` lines, diagnostics and the console (`#337`).
//!
//! A few huge messages can hold as much memory as thousands of normal ones, so every history
//! has a limit in bytes as well as in entries, and one message has a limit of its own. Readers
//! follow it with a sequence number and are told how many entries they missed.

use std::borrow::Cow;
use std::collections::VecDeque;

use fablex_scene::Diagnostic;

use crate::runtime::ScriptLogEntry;

/// Longest single log message or console line kept, in bytes. The rest is cut and counted.
pub const MAX_LOG_MESSAGE_BYTES: usize = 16 * 1024;

/// Longest text field of a retained diagnostic, in bytes.
pub const MAX_DIAGNOSTIC_FIELD_BYTES: usize = 4 * 1024;

/// Maximum number of `fablex.log.*` entries retained in memory for the overlay console (#268).
pub const MAX_CONSOLE_LOG_LINES: usize = 4_096;

/// Maximum text retained for those entries, in bytes.
pub const MAX_CONSOLE_LOG_BYTES: usize = 4 * 1024 * 1024;

/// Maximum number of diagnostics retained in memory.
pub const MAX_RETAINED_DIAGNOSTICS: usize = 1_024;

/// Maximum text retained for diagnostics, in bytes.
pub const MAX_DIAGNOSTIC_BYTES: usize = 1024 * 1024;

/// Room for the note that says how much was cut.
const CUT_NOTE_BYTES: usize = 48;

/// Cuts `text` to at most `max_bytes` (at least 48) at a character boundary, ending with a
/// note that says how much is missing. Shorter text is returned as it is.
#[must_use]
pub fn clip_text(text: &str, max_bytes: usize) -> Cow<'_, str> {
    if text.len() <= max_bytes {
        return Cow::Borrowed(text);
    }
    let mut keep = max_bytes.saturating_sub(CUT_NOTE_BYTES);
    while !text.is_char_boundary(keep) {
        keep -= 1;
    }
    Cow::Owned(format!(
        "{}... ({} more bytes cut)",
        &text[..keep],
        text.len() - keep
    ))
}

/// [`clip_text`] for an owned string; keeps the allocation when nothing is cut.
pub(crate) fn clip_string(text: String, max_bytes: usize) -> String {
    match clip_text(&text, max_bytes) {
        Cow::Borrowed(_) => text,
        Cow::Owned(cut) => cut,
    }
}

/// An entry of a [`BoundedHistory`].
pub trait TextWeight {
    /// Text the entry keeps in memory, in bytes.
    fn text_bytes(&self) -> usize;
}

impl TextWeight for ScriptLogEntry {
    fn text_bytes(&self) -> usize {
        self.mod_id.len() + self.message.len()
    }
}

impl TextWeight for Diagnostic {
    fn text_bytes(&self) -> usize {
        self.what.len()
            + self.why.len()
            + self.how_to_fix.len()
            + self.location.as_ref().map_or(0, String::len)
            + self.mods.iter().map(String::len).sum::<usize>()
    }
}

/// Entries recorded since a sequence number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryBatch<T> {
    /// The entries still held, oldest first.
    pub entries: Vec<T>,
    /// Sequence number to pass next time.
    pub next: u64,
    /// Entries recorded since the given number that are gone: the history was full, or another
    /// reader drained them.
    pub missed: u64,
}

/// Ring buffer limited by entries and by text bytes.
#[derive(Debug)]
pub struct BoundedHistory<T> {
    entries: VecDeque<T>,
    /// Sequence number of the oldest entry held.
    first: u64,
    bytes: usize,
    max_entries: usize,
    max_bytes: usize,
}

impl<T: TextWeight + Clone> BoundedHistory<T> {
    /// An empty history with both limits.
    #[must_use]
    pub fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            first: 0,
            bytes: 0,
            max_entries,
            max_bytes,
        }
    }

    /// Adds `entry` and drops the oldest ones over the limits. The newest entry always stays.
    pub fn push(&mut self, entry: T) {
        self.bytes += entry.text_bytes();
        self.entries.push_back(entry);
        while self.entries.len() > 1
            && (self.entries.len() > self.max_entries || self.bytes > self.max_bytes)
        {
            if let Some(old) = self.entries.pop_front() {
                self.bytes -= old.text_bytes();
                self.first += 1;
            }
        }
    }

    /// Sequence number the next entry will get. Never goes backwards.
    #[must_use]
    pub fn next_seq(&self) -> u64 {
        self.first + self.entries.len() as u64
    }

    /// Entries from sequence number `seq` on, and how many of them are gone.
    #[must_use]
    pub fn since(&self, seq: u64) -> HistoryBatch<T> {
        let skip = usize::try_from(seq.saturating_sub(self.first)).unwrap_or(usize::MAX);
        HistoryBatch {
            entries: self.entries.iter().skip(skip).cloned().collect(),
            next: self.next_seq(),
            missed: self.first.saturating_sub(seq),
        }
    }

    pub(crate) fn all(&self) -> Vec<T> {
        self.entries.iter().cloned().collect()
    }

    /// Empties the history; sequence numbers go on.
    pub(crate) fn take(&mut self) -> Vec<T> {
        self.first = self.next_seq();
        self.bytes = 0;
        std::mem::take(&mut self.entries).into()
    }
}

/// Cuts the text fields of a diagnostic to [`MAX_DIAGNOSTIC_FIELD_BYTES`] each, so it stays
/// readable: code, mods and every field are still there.
pub(crate) fn clip_diagnostic(mut diag: Diagnostic) -> Diagnostic {
    let clip = |s: String| clip_string(s, MAX_DIAGNOSTIC_FIELD_BYTES);
    diag.what = clip(diag.what);
    diag.why = clip(diag.why);
    diag.how_to_fix = clip(diag.how_to_fix);
    diag.location = diag.location.map(clip);
    diag
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(message: String) -> ScriptLogEntry {
        ScriptLogEntry {
            mod_id: "m".into(),
            level: "info",
            message,
        }
    }

    #[test]
    fn text_is_cut_at_a_character_boundary_and_says_so() {
        assert_eq!(clip_text("short", 100), "short");
        for max in 60..70 {
            let text = "\u{1F409}\u{e9}".repeat(50); // 4-byte and 2-byte characters
            let cut = clip_text(&text, max);
            assert!(cut.len() <= max, "{} > {max}", cut.len());
            assert!(cut.ends_with("more bytes cut)"), "{cut}");
        }
        let exact = "x".repeat(64);
        assert_eq!(clip_text(&exact, 64), exact);
    }

    #[test]
    fn history_is_bounded_in_bytes_and_reports_what_a_reader_missed() {
        let mut h = BoundedHistory::new(1000, 1000);
        for i in 0..50 {
            h.push(entry(format!("{i:03}{}", "x".repeat(96))));
        }
        assert!(h.bytes <= 1000);
        assert_eq!(h.next_seq(), 50);
        let batch = h.since(0);
        assert_eq!(batch.entries.len(), 10);
        assert_eq!(batch.missed, 40);
        assert!(batch.entries[0].message.starts_with("040"));
        let batch = h.since(45);
        assert_eq!((batch.entries.len(), batch.missed), (5, 0));
        assert_eq!(h.since(batch.next).entries.len(), 0);

        // One entry over the limit still shows up, alone.
        h.push(entry("y".repeat(5000)));
        assert_eq!(h.all().len(), 1);
        h.push(entry("z".into()));
        assert_eq!(h.all().len(), 1);
        assert_eq!(h.bytes, 2);

        let _ = h.take();
        assert_eq!((h.bytes, h.next_seq()), (0, 52));
        h.push(entry("after".into()));
        assert_eq!(h.since(52).entries.len(), 1);
    }

    #[test]
    fn history_is_bounded_in_entries() {
        let mut h = BoundedHistory::new(3, 1_000_000);
        for i in 0..5 {
            h.push(entry(i.to_string()));
        }
        assert_eq!(h.since(0).missed, 2);
        assert_eq!(h.all()[0].message, "2");
    }
}
