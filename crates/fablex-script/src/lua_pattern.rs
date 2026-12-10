//! Budgeted port of the Lua 5.4 pattern matcher (`lstrlib.c`).
//!
//! The VM instruction hook never fires while a C function runs, so a pathological
//! pattern passed to the stock `string.find` / `match` / `gmatch` / `gsub` (for example
//! `string.find(string.rep("a", 1e5), ".-.-.-.-b")`) can pin the game thread for minutes.
//! This is a line-for-line port of the stock matcher that charges every matcher step to
//! a [`StepBudget`], so the sandbox can stop it with the same `FX-E402` quota error as
//! an over-long Lua loop. Semantics match Lua 5.4 (see the differential tests in
//! `sandbox.rs`), including the 200-level recursion limit and error messages.
//!
//! Because this file is derived from Lua's `lstrlib.c`, Lua's MIT notice applies to it in
//! addition to this file's MPL-2.0 license:
//!
//! Copyright (C) 1994-2024 Lua.org, PUC-Rio.
//!
//! Permission is hereby granted, free of charge, to any person obtaining a copy of this
//! software and associated documentation files (the "Software"), to deal in the Software
//! without restriction, including without limitation the rights to use, copy, modify, merge,
//! publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons
//! to whom the Software is furnished to do so, subject to the following conditions:
//!
//! The above copyright notice and this permission notice shall be included in all copies or
//! substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED,
//! INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR
//! PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE
//! FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
//! OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
//! DEALINGS IN THE SOFTWARE.

/// Maximum number of captures (`LUA_MAXCAPTURES`).
pub(crate) const MAX_CAPTURES: usize = 32;
/// Maximum matcher recursion depth (`MAXCCALLS`).
const MAX_MATCH_DEPTH: u32 = 200;
const L_ESC: u8 = b'%';
const SPECIALS: &[u8] = b"^$*+?.([%-";

/// Receives matcher work so the caller can enforce a step budget.
pub(crate) trait StepBudget {
    /// Charges `steps` matcher steps. Returns `false` to abort the match.
    fn charge(&mut self, steps: u64) -> bool;
}

/// Why a match could not complete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PatternError {
    /// Malformed pattern or capture misuse, with the stock Lua message.
    Pattern(String),
    /// The [`StepBudget`] refused more work.
    Budget,
}

/// One capture result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Capture {
    /// Substring `src[start..end]`.
    Str(usize, usize),
    /// Position capture `()`, already 1-based.
    Pos(usize),
}

#[derive(Clone, Copy)]
struct CaptureSlot {
    init: usize,
    len: isize,
}

const CAP_UNFINISHED: isize = -1;
const CAP_POSITION: isize = -2;
/// Steps are accumulated locally and charged in chunks to keep the hot path cheap.
const CHARGE_CHUNK: u64 = 256;

/// Matcher state for one subject/pattern pair (`MatchState`).
pub(crate) struct Matcher<'a, B: StepBudget> {
    src: &'a [u8],
    pat: &'a [u8],
    depth: u32,
    level: usize,
    capture: [CaptureSlot; MAX_CAPTURES],
    pending: u64,
    budget: &'a mut B,
}

type MResult = Result<Option<usize>, PatternError>;

impl<'a, B: StepBudget> Matcher<'a, B> {
    pub(crate) fn new(src: &'a [u8], pat: &'a [u8], budget: &'a mut B) -> Self {
        Self {
            src,
            pat,
            depth: MAX_MATCH_DEPTH,
            level: 0,
            capture: [CaptureSlot { init: 0, len: 0 }; MAX_CAPTURES],
            pending: 0,
            budget,
        }
    }

    /// Resets per-attempt state (`reprepstate`).
    pub(crate) fn reset(&mut self) {
        self.level = 0;
        self.depth = MAX_MATCH_DEPTH;
    }

    /// Flushes uncharged steps to the budget.
    pub(crate) fn flush(&mut self) -> Result<(), PatternError> {
        let n = std::mem::take(&mut self.pending);
        if n > 0 && !self.budget.charge(n) {
            return Err(PatternError::Budget);
        }
        Ok(())
    }

    #[inline]
    fn step(&mut self) -> Result<(), PatternError> {
        self.pending += 1;
        if self.pending >= CHARGE_CHUNK {
            self.flush()?;
        }
        Ok(())
    }

    /// Pattern byte at `i`, or `0` past the end (C reads the terminating NUL).
    #[inline]
    fn p(&self, i: usize) -> u8 {
        self.pat.get(i).copied().unwrap_or(0)
    }

    /// Subject byte at `i`, or `0` past the end.
    #[inline]
    fn s(&self, i: usize) -> u8 {
        self.src.get(i).copied().unwrap_or(0)
    }

    fn check_capture(&self, l: u8) -> Result<usize, PatternError> {
        // C computes `l - '1'` as an int, so `%0` reports "%0", not a wrapped byte.
        let idx = i32::from(l) - i32::from(b'1');
        if idx < 0 || idx as usize >= self.level || self.capture[idx as usize].len == CAP_UNFINISHED
        {
            return Err(PatternError::Pattern(format!(
                "invalid capture index %{}",
                idx + 1
            )));
        }
        Ok(idx as usize)
    }

    fn capture_to_close(&self) -> Result<usize, PatternError> {
        (0..self.level)
            .rev()
            .find(|&l| self.capture[l].len == CAP_UNFINISHED)
            .ok_or_else(|| PatternError::Pattern("invalid pattern capture".into()))
    }

    fn class_end(&self, mut p: usize) -> Result<usize, PatternError> {
        let c = self.p(p);
        p += 1;
        if c == L_ESC {
            if p >= self.pat.len() {
                return Err(PatternError::Pattern(
                    "malformed pattern (ends with '%')".into(),
                ));
            }
            return Ok(p + 1);
        }
        if c == b'[' {
            if self.p(p) == b'^' {
                p += 1;
            }
            loop {
                if p >= self.pat.len() {
                    return Err(PatternError::Pattern(
                        "malformed pattern (missing ']')".into(),
                    ));
                }
                let cc = self.p(p);
                p += 1;
                if cc == L_ESC && p < self.pat.len() {
                    p += 1;
                }
                if self.p(p) == b']' {
                    break;
                }
            }
            return Ok(p + 1);
        }
        Ok(p)
    }

    fn match_bracket_class(&self, c: u8, mut p: usize, ec: usize) -> bool {
        let mut sig = true;
        if self.p(p + 1) == b'^' {
            sig = false;
            p += 1;
        }
        loop {
            p += 1;
            if p >= ec {
                break;
            }
            if self.p(p) == L_ESC {
                p += 1;
                if match_class(c, self.p(p)) {
                    return sig;
                }
            } else if self.p(p + 1) == b'-' && p + 2 < ec {
                p += 2;
                if self.p(p - 2) <= c && c <= self.p(p) {
                    return sig;
                }
            } else if self.p(p) == c {
                return sig;
            }
        }
        !sig
    }

    fn single_match(&mut self, s: usize, p: usize, ep: usize) -> Result<bool, PatternError> {
        self.step()?;
        if s >= self.src.len() {
            return Ok(false);
        }
        let c = self.src[s];
        Ok(match self.p(p) {
            b'.' => true,
            L_ESC => match_class(c, self.p(p + 1)),
            b'[' => self.match_bracket_class(c, p, ep - 1),
            pc => pc == c,
        })
    }

    fn match_balance(&mut self, s: usize, p: usize) -> MResult {
        if p + 1 >= self.pat.len() {
            return Err(PatternError::Pattern(
                "malformed pattern (missing arguments to '%b')".into(),
            ));
        }
        if s >= self.src.len() || self.src[s] != self.pat[p] {
            return Ok(None);
        }
        let (b, e) = (self.pat[p], self.pat[p + 1]);
        let mut cont = 1;
        let mut s = s + 1;
        while s < self.src.len() {
            self.step()?;
            let c = self.src[s];
            if c == e {
                cont -= 1;
                if cont == 0 {
                    return Ok(Some(s + 1));
                }
            } else if c == b {
                cont += 1;
            }
            s += 1;
        }
        Ok(None)
    }

    fn max_expand(&mut self, s: usize, p: usize, ep: usize) -> MResult {
        let mut i = 0usize;
        while self.single_match(s + i, p, ep)? {
            i += 1;
        }
        loop {
            if let Some(r) = self.do_match(s + i, ep + 1)? {
                return Ok(Some(r));
            }
            if i == 0 {
                return Ok(None);
            }
            i -= 1;
        }
    }

    fn min_expand(&mut self, mut s: usize, p: usize, ep: usize) -> MResult {
        loop {
            if let Some(r) = self.do_match(s, ep + 1)? {
                return Ok(Some(r));
            }
            if self.single_match(s, p, ep)? {
                s += 1;
            } else {
                return Ok(None);
            }
        }
    }

    fn start_capture(&mut self, s: usize, p: usize, what: isize) -> MResult {
        if self.level >= MAX_CAPTURES {
            return Err(PatternError::Pattern("too many captures".into()));
        }
        self.capture[self.level] = CaptureSlot { init: s, len: what };
        self.level += 1;
        let res = self.do_match(s, p)?;
        if res.is_none() {
            self.level -= 1;
        }
        Ok(res)
    }

    fn end_capture(&mut self, s: usize, p: usize) -> MResult {
        let l = self.capture_to_close()?;
        self.capture[l].len = (s - self.capture[l].init) as isize;
        let res = self.do_match(s, p)?;
        if res.is_none() {
            self.capture[l].len = CAP_UNFINISHED;
        }
        Ok(res)
    }

    fn match_capture(&mut self, s: usize, l: u8) -> MResult {
        let l = self.check_capture(l)?;
        let init = self.capture[l].init;
        // A position capture (`()`) has a negative length. Stock Lua casts it to a
        // huge size_t and the length check fails, so it is simply no match.
        if self.capture[l].len < 0 {
            return Ok(None);
        }
        let len = self.capture[l].len as usize;
        self.pending += len as u64;
        if self.src.len() - s >= len && self.src[init..init + len] == self.src[s..s + len] {
            Ok(Some(s + len))
        } else {
            Ok(None)
        }
    }

    /// `match` from `lstrlib.c`: tries to match pattern position `p` at subject `s`.
    pub(crate) fn do_match(&mut self, mut s: usize, mut p: usize) -> MResult {
        if self.depth == 0 {
            return Err(PatternError::Pattern("pattern too complex".into()));
        }
        self.depth -= 1;
        let result = loop {
            self.step()?;
            if p >= self.pat.len() {
                break Some(s);
            }
            match self.pat[p] {
                b'(' => {
                    break if self.p(p + 1) == b')' {
                        self.start_capture(s, p + 2, CAP_POSITION)?
                    } else {
                        self.start_capture(s, p + 1, CAP_UNFINISHED)?
                    };
                }
                b')' => break self.end_capture(s, p + 1)?,
                b'$' if p + 1 == self.pat.len() => {
                    break (s == self.src.len()).then_some(s);
                }
                L_ESC if self.p(p + 1) == b'b' => match self.match_balance(s, p + 2)? {
                    Some(ns) => {
                        s = ns;
                        p += 4;
                        continue;
                    }
                    None => break None,
                },
                L_ESC if self.p(p + 1) == b'f' => {
                    p += 2;
                    if self.p(p) != b'[' {
                        return Err(PatternError::Pattern(
                            "missing '[' after '%f' in pattern".into(),
                        ));
                    }
                    let ep = self.class_end(p)?;
                    let prev = if s == 0 { 0 } else { self.s(s - 1) };
                    let cur = self.s(s);
                    if !self.match_bracket_class(prev, p, ep - 1)
                        && self.match_bracket_class(cur, p, ep - 1)
                    {
                        p = ep;
                        continue;
                    }
                    break None;
                }
                L_ESC if self.p(p + 1).is_ascii_digit() => {
                    match self.match_capture(s, self.p(p + 1))? {
                        Some(ns) => {
                            s = ns;
                            p += 2;
                            continue;
                        }
                        None => break None,
                    }
                }
                _ => {
                    let ep = self.class_end(p)?;
                    let q = self.p(ep);
                    if !self.single_match(s, p, ep)? {
                        if q == b'*' || q == b'?' || q == b'-' {
                            p = ep + 1;
                            continue;
                        }
                        break None;
                    }
                    match q {
                        b'?' => {
                            if let Some(r) = self.do_match(s + 1, ep + 1)? {
                                break Some(r);
                            }
                            p = ep + 1;
                            continue;
                        }
                        b'+' => break self.max_expand(s + 1, p, ep)?,
                        b'*' => break self.max_expand(s, p, ep)?,
                        b'-' => break self.min_expand(s, p, ep)?,
                        _ => {
                            s += 1;
                            p = ep;
                            continue;
                        }
                    }
                }
            }
        };
        self.depth += 1;
        Ok(result)
    }

    /// Returns capture `i` for a match `s..e` (`get_onecapture`).
    pub(crate) fn get_capture(
        &self,
        i: usize,
        s: usize,
        e: usize,
    ) -> Result<Capture, PatternError> {
        if i >= self.level {
            if i != 0 {
                return Err(PatternError::Pattern(format!(
                    "invalid capture index %{}",
                    i + 1
                )));
            }
            return Ok(Capture::Str(s, e));
        }
        let slot = self.capture[i];
        match slot.len {
            CAP_UNFINISHED => Err(PatternError::Pattern("unfinished capture".into())),
            CAP_POSITION => Ok(Capture::Pos(slot.init + 1)),
            len => Ok(Capture::Str(slot.init, slot.init + len as usize)),
        }
    }

    /// All captures of a match (`push_captures`); `whole` is `Some((s, e))` when the whole
    /// match should stand in for a capture-less pattern.
    pub(crate) fn captures(
        &self,
        whole: Option<(usize, usize)>,
    ) -> Result<Vec<Capture>, PatternError> {
        let n = if self.level == 0 && whole.is_some() {
            1
        } else {
            self.level
        };
        let (s, e) = whole.unwrap_or((0, 0));
        (0..n).map(|i| self.get_capture(i, s, e)).collect()
    }
}

/// `true` when `pat` has no magic characters (`nospecials`).
pub(crate) fn no_specials(pat: &[u8]) -> bool {
    !pat.iter().any(|c| SPECIALS.contains(c))
}

/// Plain substring search (`lmemfind`).
pub(crate) fn find_plain(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if needle.len() > hay.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Lua's `posrelatI`: converts a relative initial position to an absolute 1-based one.
pub(crate) fn posrelat_i(pos: i64, len: usize) -> usize {
    if pos > 0 {
        pos as usize
    } else if pos == 0 || pos < -(len as i64) {
        1
    } else {
        (len as i64 + pos + 1) as usize
    }
}

/// C-locale `<ctype.h>` class test used by `%a`, `%d`, ... (`match_class`).
fn match_class(c: u8, cl: u8) -> bool {
    let res = match cl.to_ascii_lowercase() {
        b'a' => c.is_ascii_alphabetic(),
        b'c' => c.is_ascii_control(),
        b'd' => c.is_ascii_digit(),
        b'g' => c.is_ascii_graphic(),
        b'l' => c.is_ascii_lowercase(),
        b'p' => c.is_ascii_punctuation(),
        b's' => matches!(c, b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r'),
        b'u' => c.is_ascii_uppercase(),
        b'w' => c.is_ascii_alphanumeric(),
        b'x' => c.is_ascii_hexdigit(),
        // Deprecated but still accepted by Lua 5.4.
        b'z' => c == 0,
        _ => return cl == c,
    };
    if cl.is_ascii_uppercase() {
        !res
    } else {
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Unlimited(u64);
    impl StepBudget for Unlimited {
        fn charge(&mut self, steps: u64) -> bool {
            self.0 += steps;
            true
        }
    }

    struct Capped(u64);
    impl StepBudget for Capped {
        fn charge(&mut self, steps: u64) -> bool {
            self.0 = self.0.saturating_sub(steps);
            self.0 > 0
        }
    }

    fn first_match(src: &str, pat: &str) -> Option<(usize, usize)> {
        let mut b = Unlimited(0);
        let mut m = Matcher::new(src.as_bytes(), pat.as_bytes(), &mut b);
        for s in 0..=src.len() {
            m.reset();
            if let Some(e) = m.do_match(s, 0).unwrap() {
                return Some((s, e));
            }
        }
        None
    }

    #[test]
    fn basic_classes_and_quantifiers() {
        assert_eq!(first_match("hello world", "o w"), Some((4, 7)));
        assert_eq!(first_match("  trim  ", "%S+"), Some((2, 6)));
        assert_eq!(first_match("a1b22c333", "%d+"), Some((1, 2)));
        assert_eq!(first_match("THE (quick) fox", "%b()"), Some((4, 11)));
        assert_eq!(first_match("THE (quick) fox", "%f[%a]%a+"), Some((0, 3)));
        assert_eq!(first_match("abc", "[^a]"), Some((1, 2)));
        assert_eq!(first_match("abc", "x?a"), Some((0, 1)));
    }

    #[test]
    fn pathological_pattern_stops_on_budget() {
        let src = "a".repeat(20_000);
        let mut b = Capped(1_000_000);
        let mut m = Matcher::new(src.as_bytes(), b".-.-.-.-b", &mut b);
        let mut err = None;
        for s in 0..=src.len() {
            m.reset();
            match m.do_match(s, 0).and_then(|r| m.flush().map(|()| r)) {
                Ok(Some(_)) => panic!("unexpected match"),
                Ok(None) => {}
                Err(e) => {
                    err = Some(e);
                    break;
                }
            }
        }
        assert_eq!(err, Some(PatternError::Budget));
    }
}
