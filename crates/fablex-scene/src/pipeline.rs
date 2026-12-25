//! Lock-free `ArcSwap`-backed runtime value pipeline registry.
//!
//! Implements §5.1 of the FableExt architecture: every numeric seam evaluates handlers
//! through six ordered phases (`Validate -> BaseOverride -> Additive -> Multiplicative ->
//! Clamp -> PostCommit`), calling [`fablex_bridge_api::value_pipeline::resolve`] on a
//! stack buffer of 32 contributions with zero heap allocations on the hot path.
//!
//! - Pure phases (`Validate` through `Clamp`) execute inside [`enter_pure_phase`], so
//!   actuators, co-save writes, and event emits can detect and refuse pure-phase side
//!   effects. `PostCommit` runs after the purity guard is dropped.
//! - Strong overrides require the owning mod to have declared the seam in its manifest's
//!   `pipeline_overrides` (Rule 8).
//! - `[pipelines.winners]` pins an explicit strong-override winner per seam.
//! - Re-entrant evaluation of a seam from inside one of its own handlers immediately
//!   returns `base` with `reentrant: true` (Rule 11).
//! - Tracing costs zero allocations when disabled; when enabled per-seam or in dev mode,
//!   each evaluation stores a phase-ordered trace in a bounded per-seam ring.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use fablex_bridge_api::seams::{
    enter_pure_phase, is_valid_seam_id, SeamSpec, BUILTIN_SEAMS, MAX_SEAM_ID_BYTES,
};
use fablex_bridge_api::value_pipeline::{
    format_chain, resolve, FixedTrace, Op, Phase, PhasedContribution, Rejected, Resolution,
    ValueDomain,
};
use fablex_bridge_api::{HookContext, ModSide};
use thiserror::Error;

/// Stack capacity for zero-allocation contribution gathering during [`PipelineRegistry::evaluate`].
pub const STACK_CONTRIBUTION_CAP: usize = 32;

/// Maximum number of recent traces retained per seam when tracing is enabled.
pub const MAX_TRACES_PER_SEAM: usize = 64;

/// Maximum re-entrant seam nesting depth tracked on one thread without allocating.
const MAX_ACTIVE_SEAM_DEPTH: usize = 16;

/// Opaque handle returned when registering a handler or standing constant on a seam.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PipelineHandle(pub u64);

impl PipelineHandle {
    /// Returns the raw numeric handle ID.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Errors returned when registering a pipeline handler or standing constant.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PipelineError {
    /// Seam name did not satisfy [`is_valid_seam_id`].
    #[error("invalid seam id '{0}' (expected lowercase dotted words like 'economy.price')")]
    InvalidSeam(String),
    /// Mod attempted to register a strong override on a seam not listed in its manifest's
    /// `pipeline_overrides` (Rule 8, `FX-E252`).
    #[error("mod '{mod_id}' cannot register an override on seam '{seam}' without declaring it in manifest.json `pipeline_overrides` (FX-E252)")]
    UndeclaredOverride {
        /// Mod ID that attempted the override.
        mod_id: String,
        /// Target seam ID.
        seam: String,
    },
    /// Mod attempted to register a `Validate` veto handler on a seam that does not allow vetoes.
    #[error("seam '{seam}' is not vetoable and does not accept Validate handlers")]
    NotVetoable {
        /// Target seam ID.
        seam: String,
    },
    /// Standing operand failed [`Op::check`].
    #[error("invalid pipeline operand: {0}")]
    RejectedOperand(#[from] Rejected),
}

/// Decision returned by a `Validate` phase handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidateDecision {
    /// Allow the action to proceed.
    Allow,
    /// Veto the action with a human-readable reason.
    Veto(String),
}

/// Result of one [`PipelineRegistry::evaluate`] call.
#[derive(Debug, Clone, PartialEq)]
pub struct PipelineOutcome {
    /// Final resolved value (or `base` if vetoed or re-entrant).
    pub value: f64,
    /// Unmodified base value supplied by the caller.
    pub base: f64,
    /// Raw phased resolution metadata and flags.
    pub resolution: Resolution,
    /// If a `Validate` handler vetoed the action: `(mod_id, reason)`.
    pub vetoed: Option<(String, String)>,
    /// `true` when this seam was already being evaluated on the current thread (Rule 11).
    pub reentrant: bool,
    /// Mod ID whose override won, if any override took effect.
    pub override_winner: Option<Arc<str>>,
    /// Strongest rival mod ID that lost to `override_winner`, if any.
    pub override_rival: Option<Arc<str>>,
    /// Any dynamic handler returns rejected by [`Op::check`] (`(mod_id, reason)`).
    pub rejected_operands: Vec<(Arc<str>, Rejected)>,
    /// Formatted phase-order trace when tracing was active for this seam.
    pub trace: Option<String>,
}

/// One recorded evaluation in a seam's trace ring.
#[derive(Debug, Clone, PartialEq)]
pub struct PipelineTraceEntry {
    /// Monotonic trace sequence number.
    pub seq: u64,
    /// Seam ID that was evaluated.
    pub seam: String,
    /// Base value supplied by the caller.
    pub base: f64,
    /// Final resolved value.
    pub final_value: f64,
    /// Veto `(mod_id, reason)`, if vetoed.
    pub vetoed: Option<(String, String)>,
    /// Resolution `FLAG_*` bits.
    pub flags: u8,
    /// Formatted chain (`base(25) -> fees(+10) -> economy(*1.2) = 42`).
    pub chain: String,
}

/// Callback signature for a `Validate` phase handler. The number is the seam's base value.
pub type ValidateFn = Arc<dyn Fn(&HookContext, f64) -> ValidateDecision + Send + Sync>;
/// Callback signature for a `BaseOverride`, `Additive`, or `Multiplicative` phase handler. The
/// number is the seam's base value.
pub type NumberFn = Arc<dyn Fn(&HookContext, f64) -> Option<f64> + Send + Sync>;
/// Callback signature for a `Clamp` phase handler returning `(min, max)`. The number is the seam's
/// base value.
pub type ClampFn =
    Arc<dyn Fn(&HookContext, f64) -> Option<(Option<f64>, Option<f64>)> + Send + Sync>;
/// Callback signature for a `PostCommit` observer handler.
pub type PostCommitFn = Arc<dyn Fn(&HookContext, &PipelineOutcome) + Send + Sync>;

/// Dynamic callback or standing constant attached to a seam.
#[derive(Clone)]
pub enum PipelineCallback {
    /// `Validate` phase handler (only on vetoable seams).
    Validate(ValidateFn),
    /// `BaseOverride` phase handler. Returning `None` contributes nothing.
    Override {
        /// Higher wins among overrides of equal strength.
        priority: i32,
        /// Weak overrides yield silently to any strong override.
        weak: bool,
        /// Pure handler returning the replacement base value.
        cb: NumberFn,
    },
    /// `Additive` phase handler. Returning `None` contributes nothing.
    Add(NumberFn),
    /// `Multiplicative` phase handler. Returning `None` contributes nothing.
    Multiply(NumberFn),
    /// `Clamp` phase handler. Returning `None` contributes nothing.
    Clamp(ClampFn),
    /// `PostCommit` observer handler. Allowed to perform side effects.
    PostCommit(PostCommitFn),
    /// Standing operand evaluated without invoking a callback.
    Constant(Op),
}

impl PipelineCallback {
    /// Returns the [`Phase`] this callback or constant belongs to.
    #[must_use]
    pub const fn phase(&self) -> Phase {
        match self {
            Self::Validate(_) => Phase::Validate,
            Self::Override { .. } => Phase::BaseOverride,
            Self::Add(_) => Phase::Additive,
            Self::Multiply(_) => Phase::Multiplicative,
            Self::Clamp(_) => Phase::Clamp,
            Self::PostCommit(_) => Phase::PostCommit,
            Self::Constant(op) => op.phase(),
        }
    }

    /// Returns `true` if this registration is a strong override requiring manifest declaration.
    #[must_use]
    pub const fn is_strong_override(&self) -> bool {
        matches!(
            self,
            Self::Override { weak: false, .. } | Self::Constant(Op::Override { weak: false, .. })
        )
    }
}

impl fmt::Debug for PipelineCallback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Validate(_) => f.write_str("Validate(<fn>)"),
            Self::Override { priority, weak, .. } => f
                .debug_struct("Override")
                .field("priority", priority)
                .field("weak", weak)
                .finish(),
            Self::Add(_) => f.write_str("Add(<fn>)"),
            Self::Multiply(_) => f.write_str("Multiply(<fn>)"),
            Self::Clamp(_) => f.write_str("Clamp(<fn>)"),
            Self::PostCommit(_) => f.write_str("PostCommit(<fn>)"),
            Self::Constant(op) => f.debug_tuple("Constant").field(op).finish(),
        }
    }
}

/// What of a mod is suspended. The parts are kept apart because each has its own reasons: a save
/// can switch the whole mod off while one side is also suspended for its errors.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Suspension {
    whole_mod: bool,
    lua: bool,
    native: bool,
}

fn is_suspended(suspended: &BTreeMap<String, Suspension>, entry: &PipelineEntry) -> bool {
    suspended.get(entry.mod_id.as_ref()).is_some_and(|s| {
        s.whole_mod
            || match entry.side {
                ModSide::Lua => s.lua,
                ModSide::Native => s.native,
            }
    })
}

#[derive(Clone)]
struct PipelineEntry {
    handle: PipelineHandle,
    mod_id: Arc<str>,
    side: ModSide,
    load_index: u32,
    phase: Phase,
    seq: u64,
    site_id: u32,
    callback: PipelineCallback,
}

type SeamList = Arc<Vec<PipelineEntry>>;
type SeamTable = BTreeMap<String, SeamList>;

fn insert_canonical(list: &mut Vec<PipelineEntry>, entry: PipelineEntry) {
    let at = list.partition_point(|e| {
        (e.phase, e.mod_id.as_ref(), e.seq) <= (entry.phase, entry.mod_id.as_ref(), entry.seq)
    });
    list.insert(at, entry);
}

#[derive(Clone, Copy)]
struct InlineSeam {
    bytes: [u8; MAX_SEAM_ID_BYTES],
    len: u8,
}

impl InlineSeam {
    const EMPTY: Self = Self {
        bytes: [0u8; MAX_SEAM_ID_BYTES],
        len: 0,
    };

    fn from_str(s: &str) -> Self {
        let mut out = Self::EMPTY;
        let take = s.len().min(MAX_SEAM_ID_BYTES);
        out.bytes[..take].copy_from_slice(&s.as_bytes()[..take]);
        out.len = take as u8;
        out
    }

    fn matches(&self, s: &str) -> bool {
        &self.bytes[..usize::from(self.len)] == s.as_bytes()
    }
}

struct ActiveSeamStack {
    depth: usize,
    items: [InlineSeam; MAX_ACTIVE_SEAM_DEPTH],
}

impl ActiveSeamStack {
    const fn new() -> Self {
        Self {
            depth: 0,
            items: [InlineSeam::EMPTY; MAX_ACTIVE_SEAM_DEPTH],
        }
    }

    fn contains(&self, seam: &str) -> bool {
        let limit = self.depth.min(MAX_ACTIVE_SEAM_DEPTH);
        self.items[..limit].iter().any(|item| item.matches(seam))
    }

    fn push(&mut self, seam: &str) {
        if self.depth < MAX_ACTIVE_SEAM_DEPTH {
            self.items[self.depth] = InlineSeam::from_str(seam);
        }
        self.depth += 1;
    }

    fn pop(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }
}

thread_local! {
    static ACTIVE_SEAMS: RefCell<ActiveSeamStack> = const { RefCell::new(ActiveSeamStack::new()) };
}

struct ActiveSeamGuard;

impl Drop for ActiveSeamGuard {
    fn drop(&mut self) {
        ACTIVE_SEAMS.with(|cell| cell.borrow_mut().pop());
    }
}

fn try_enter_seam(seam: &str) -> Option<ActiveSeamGuard> {
    ACTIVE_SEAMS.with(|cell| {
        let mut stack = cell.borrow_mut();
        if stack.contains(seam) {
            return None;
        }
        stack.push(seam);
        Some(ActiveSeamGuard)
    })
}

const EMPTY_CONTRIB: PhasedContribution<'static> = PhasedContribution {
    owner: "",
    load_index: 0,
    op: Op::Add(0.0),
};

/// Wait-free `ArcSwap`-backed registry for all runtime value pipeline seams.
pub struct PipelineRegistry {
    next_id: AtomicU64,
    next_trace_seq: AtomicU64,
    table: ArcSwap<SeamTable>,
    specs: ArcSwap<BTreeMap<String, SeamSpec>>,
    suspended: ArcSwap<BTreeMap<String, Suspension>>,
    pinned_winners: ArcSwap<BTreeMap<String, Arc<str>>>,
    traced_seams: ArcSwap<BTreeSet<String>>,
    dev_mode: AtomicBool,
    load_indices: RwLock<BTreeMap<String, u32>>,
    declared_overrides: RwLock<BTreeMap<String, BTreeSet<String>>>,
    traces: Mutex<BTreeMap<String, VecDeque<PipelineTraceEntry>>>,
    /// Evaluations running now, on any thread.
    running: AtomicUsize,
}

/// Counts one running evaluation until it is dropped.
struct RunningGuard<'a>(&'a AtomicUsize);

impl<'a> RunningGuard<'a> {
    fn enter(running: &'a AtomicUsize) -> Self {
        running.fetch_add(1, Ordering::SeqCst);
        Self(running)
    }
}

impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Default for PipelineRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for PipelineRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let guard = self.table.load();
        f.debug_struct("PipelineRegistry")
            .field("active_seams", &guard.len())
            .field("total_entries", &self.total_count())
            .field("dev_mode", &self.dev_mode.load(Ordering::Relaxed))
            .finish()
    }
}

impl PipelineRegistry {
    /// Creates a registry pre-populated with [`BUILTIN_SEAMS`].
    #[must_use]
    pub fn new() -> Self {
        let mut specs = BTreeMap::new();
        for spec in BUILTIN_SEAMS {
            specs.insert(spec.id.to_owned(), *spec);
        }
        Self {
            next_id: AtomicU64::new(1),
            next_trace_seq: AtomicU64::new(1),
            table: ArcSwap::from_pointee(BTreeMap::new()),
            specs: ArcSwap::from_pointee(specs),
            suspended: ArcSwap::from_pointee(BTreeMap::new()),
            pinned_winners: ArcSwap::from_pointee(BTreeMap::new()),
            traced_seams: ArcSwap::from_pointee(BTreeSet::new()),
            dev_mode: AtomicBool::new(false),
            load_indices: RwLock::new(BTreeMap::new()),
            declared_overrides: RwLock::new(BTreeMap::new()),
            traces: Mutex::new(BTreeMap::new()),
            running: AtomicUsize::new(0),
        }
    }

    /// Registers or replaces a [`SeamSpec`].
    pub fn register_seam(&self, spec: SeamSpec) {
        self.specs.rcu(|current| {
            let mut next = (**current).clone();
            next.insert(spec.id.to_owned(), spec);
            next
        });
    }

    /// Looks up the [`SeamSpec`] registered for `seam`, if any.
    #[must_use]
    pub fn seam_spec(&self, seam: &str) -> Option<SeamSpec> {
        self.specs.load().get(seam).copied()
    }

    /// Lists every known seam ID in canonical sorted order.
    #[must_use]
    pub fn known_seams(&self) -> Vec<String> {
        self.specs.load().keys().cloned().collect()
    }

    /// Records the active load order so override tie-breaking reflects the solved order.
    /// Also updates `load_index` on any already-registered entries.
    pub fn set_load_order(&self, mod_ids: &[String]) {
        let mut indices = BTreeMap::new();
        for (pos, id) in mod_ids.iter().enumerate() {
            indices.insert(id.clone(), u32::try_from(pos).unwrap_or(u32::MAX - 1));
        }
        {
            let mut guard = self.load_indices.write().unwrap_or_else(|e| e.into_inner());
            *guard = indices.clone();
        }
        self.table.rcu(|current| {
            let mut next = SeamTable::new();
            for (seam, list) in current.iter() {
                let seam_site = fablex_bridge_api::breadcrumbs::intern_site(seam);
                let updated: Vec<PipelineEntry> = list
                    .iter()
                    .map(|e| {
                        let mut c = e.clone();
                        c.load_index = indices.get(c.mod_id.as_ref()).copied().unwrap_or(0);
                        if c.site_id == 0 && seam_site != 0 {
                            c.site_id = seam_site;
                        }
                        c
                    })
                    .collect();
                next.insert(seam.clone(), Arc::new(updated));
            }
            next
        });
    }

    /// Declares the exact set of seams `mod_id` is permitted to strongly override
    /// (loaded from `manifest.json`'s `pipeline_overrides`).
    pub fn set_declared_overrides<I, S>(&self, mod_id: &str, seams: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let set: BTreeSet<String> = seams.into_iter().map(Into::into).collect();
        let mut guard = self
            .declared_overrides
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if set.is_empty() {
            guard.remove(mod_id);
        } else {
            guard.insert(mod_id.to_owned(), set);
        }
    }

    /// Returns `true` when `mod_id` declared `seam` in `pipeline_overrides`.
    #[must_use]
    pub fn is_override_declared(&self, mod_id: &str, seam: &str) -> bool {
        self.declared_overrides
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(mod_id)
            .is_some_and(|set| set.contains(seam))
    }

    /// Configures player-pinned strong-override winners (`[pipelines.winners]` in `fablex.toml`).
    pub fn set_pinned_winners(&self, winners: BTreeMap<String, String>) {
        let converted: BTreeMap<String, Arc<str>> = winners
            .into_iter()
            .map(|(seam, mod_id)| (seam, Arc::from(mod_id)))
            .collect();
        self.pinned_winners.store(Arc::new(converted));
    }

    /// Marks all of `mod_id` as suspended (handlers and constants skipped without detaching) or
    /// resumed. A side that [`Self::set_side_suspended`] has suspended stays suspended.
    pub fn set_mod_suspended(&self, mod_id: &str, suspended: bool) {
        self.update_suspension(mod_id, |s| s.whole_mod = suspended);
    }

    /// Like [`Self::set_mod_suspended`] for the entries that one part of `mod_id` registered.
    pub fn set_side_suspended(&self, mod_id: &str, side: ModSide, suspended: bool) {
        self.update_suspension(mod_id, |s| match side {
            ModSide::Lua => s.lua = suspended,
            ModSide::Native => s.native = suspended,
        });
    }

    fn update_suspension(&self, mod_id: &str, change: impl Fn(&mut Suspension)) {
        self.suspended.rcu(|current| {
            let mut next = (**current).clone();
            let entry = next.entry(mod_id.to_owned()).or_default();
            change(entry);
            if *entry == Suspension::default() {
                next.remove(mod_id);
            }
            next
        });
    }

    /// Enables or disables automatic trace recording for every evaluated seam (dev mode).
    pub fn set_dev_mode(&self, enabled: bool) {
        self.dev_mode.store(enabled, Ordering::Relaxed);
    }

    /// Enables or disables trace recording for one seam.
    pub fn set_seam_traced(&self, seam: &str, enabled: bool) {
        self.traced_seams.rcu(|current| {
            let mut next = (**current).clone();
            if enabled {
                next.insert(seam.to_owned());
            } else {
                next.remove(seam);
            }
            next
        });
    }

    /// Returns up to `count` most recent recorded traces for `seam`, oldest to newest.
    #[must_use]
    pub fn recent_traces(&self, seam: &str, count: usize) -> Vec<PipelineTraceEntry> {
        let guard = self.traces.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ring) = guard.get(seam) else {
            return Vec::new();
        };
        let keep = count.min(ring.len());
        let skip = ring.len() - keep;
        ring.iter().skip(skip).cloned().collect()
    }

    /// Clears recorded traces for `seam` (or all seams when `None`).
    pub fn clear_traces(&self, seam: Option<&str>) {
        let mut guard = self.traces.lock().unwrap_or_else(|e| e.into_inner());
        match seam {
            Some(s) => {
                guard.remove(s);
            }
            None => guard.clear(),
        }
    }

    /// Registers a handler or standing constant owned by the Lua side of `mod_id` on `seam`.
    ///
    /// # Errors
    /// - [`PipelineError::InvalidSeam`] if `seam` is not a valid dotted seam identifier.
    /// - [`PipelineError::UndeclaredOverride`] if `callback` is a strong override and `mod_id`
    ///   has not declared `seam` in `pipeline_overrides` (Rule 8).
    /// - [`PipelineError::NotVetoable`] if `callback` is [`PipelineCallback::Validate`] on a
    ///   seam whose [`SeamSpec`] is not vetoable (Rule 9).
    /// - [`PipelineError::RejectedOperand`] if `callback` is a standing constant that fails
    ///   [`Op::check`] (Rule 10).
    pub fn register(
        &self,
        mod_id: impl Into<String>,
        seam: &str,
        callback: PipelineCallback,
    ) -> Result<PipelineHandle, PipelineError> {
        self.register_from(ModSide::Lua, mod_id, seam, callback)
    }

    /// [`Self::register`] on behalf of one part of the mod: [`Self::detach_side`] for the other
    /// part leaves this entry in place.
    ///
    /// # Errors
    /// Same as [`Self::register`].
    pub fn register_from(
        &self,
        side: ModSide,
        mod_id: impl Into<String>,
        seam: &str,
        callback: PipelineCallback,
    ) -> Result<PipelineHandle, PipelineError> {
        if !is_valid_seam_id(seam) {
            return Err(PipelineError::InvalidSeam(seam.to_owned()));
        }
        let mod_id_str = mod_id.into();

        if let PipelineCallback::Constant(op) = &callback {
            op.check()?;
        }

        if matches!(callback, PipelineCallback::Validate(_)) {
            let vetoable = self.specs.load().get(seam).is_some_and(|s| s.vetoable);
            if !vetoable {
                return Err(PipelineError::NotVetoable {
                    seam: seam.to_owned(),
                });
            }
        }

        if callback.is_strong_override() && !self.is_override_declared(&mod_id_str, seam) {
            return Err(PipelineError::UndeclaredOverride {
                mod_id: mod_id_str,
                seam: seam.to_owned(),
            });
        }

        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        let handle = PipelineHandle(seq);
        let load_index = self
            .load_indices
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&mod_id_str)
            .copied()
            .unwrap_or(0);
        let entry = PipelineEntry {
            handle,
            mod_id: Arc::from(mod_id_str),
            side,
            load_index,
            phase: callback.phase(),
            seq,
            site_id: fablex_bridge_api::breadcrumbs::intern_site(seam),
            callback,
        };

        self.table.rcu(|current| {
            let mut next = (**current).clone();
            let mut list: Vec<PipelineEntry> = next
                .get(seam)
                .map(|l| l.as_ref().clone())
                .unwrap_or_default();
            insert_canonical(&mut list, entry.clone());
            next.insert(seam.to_owned(), Arc::new(list));
            next
        });

        Ok(handle)
    }

    /// Convenience wrapper for registering a standing [`Op`] constant on `seam`.
    ///
    /// # Errors
    /// Same as [`Self::register`].
    pub fn register_constant(
        &self,
        mod_id: impl Into<String>,
        seam: &str,
        op: Op,
    ) -> Result<PipelineHandle, PipelineError> {
        self.register(mod_id, seam, PipelineCallback::Constant(op))
    }

    /// Evaluates `seam` starting from `base` with read-only `ctx`.
    ///
    /// Runs `Validate` -> pure value phases (`BaseOverride`, `Additive`, `Multiplicative`,
    /// `Clamp`) -> [`resolve`] -> `PostCommit`. When tracing is off and at most
    /// [`STACK_CONTRIBUTION_CAP`] (32) active contributions participate, this performs zero
    /// heap allocations.
    #[must_use]
    pub fn evaluate(&self, seam: &str, base: f64, ctx: &HookContext) -> PipelineOutcome {
        let Some(_reentry_guard) = try_enter_seam(seam) else {
            return PipelineOutcome {
                value: base,
                base,
                resolution: Resolution {
                    value: base,
                    flags: 0,
                    override_by: None,
                    override_rival: None,
                },
                vetoed: None,
                reentrant: true,
                override_winner: None,
                override_rival: None,
                rejected_operands: Vec::new(),
                trace: None,
            };
        };

        // Before the table is read, so that `wait_idle` after a detach sees this call.
        let _running = RunningGuard::enter(&self.running);
        let specs = self.specs.load();
        let domain = specs.get(seam).map_or(ValueDomain::FLOAT, |s| s.domain);
        let vetoable = specs.get(seam).is_some_and(|s| s.vetoable);
        let tracing_on =
            self.dev_mode.load(Ordering::Relaxed) || self.traced_seams.load().contains(seam);

        let table = self.table.load();
        let Some(entries) = table.get(seam) else {
            let res = resolve(base, domain, &mut [], None);
            let trace = if tracing_on {
                let chain = format!("base({base}) = {}", res.value);
                self.record_trace(seam, base, res.value, None, res.flags, &chain);
                Some(chain)
            } else {
                None
            };
            return PipelineOutcome {
                value: res.value,
                base,
                resolution: res,
                vetoed: None,
                reentrant: false,
                override_winner: None,
                override_rival: None,
                rejected_operands: Vec::new(),
                trace,
            };
        };

        let suspended = self.suspended.load();
        let pinned_map = self.pinned_winners.load();
        let pinned_winner = pinned_map.get(seam).map(Arc::as_ref);

        let mut stack_buf = [EMPTY_CONTRIB; STACK_CONTRIBUTION_CAP];
        let mut stack_len = 0usize;
        let mut spill: Vec<PhasedContribution<'_>> = Vec::new();
        let mut rejected_operands: Vec<(Arc<str>, Rejected)> = Vec::new();
        let mut vetoed: Option<(String, String)> = None;

        // Scope pure-phase guard tightly around Validate + operand gathering.
        {
            let _pure_guard = enter_pure_phase(seam);

            // Phase 0: Validate (only on vetoable seams).
            if vetoable {
                for entry in entries.iter() {
                    if entry.phase != Phase::Validate {
                        continue;
                    }
                    if is_suspended(&suspended, entry) {
                        continue;
                    }
                    if let PipelineCallback::Validate(cb) = &entry.callback {
                        let _crumb = fablex_bridge_api::breadcrumbs::CrumbGuard::enter_global(
                            fablex_bridge_api::breadcrumbs::Boundary::PipelineHandler,
                            fablex_bridge_api::breadcrumbs::Mark {
                                mod_ix: u16::try_from(entry.load_index)
                                    .unwrap_or(fablex_bridge_api::breadcrumbs::MOD_CORE),
                                site: entry.site_id,
                                frame: fablex_bridge_api::breadcrumbs::current_frame(),
                                t_us: fablex_bridge_api::breadcrumbs::now_us(),
                                arg: entry.phase as u64,
                            },
                        );
                        if let ValidateDecision::Veto(reason) = cb(ctx, base) {
                            vetoed = Some((entry.mod_id.to_string(), reason));
                            break;
                        }
                    }
                }
            }

            // Phases 1..=4: Gather operands if not vetoed.
            if vetoed.is_none() {
                for entry in entries.iter() {
                    if matches!(entry.phase, Phase::Validate | Phase::PostCommit) {
                        continue;
                    }
                    if is_suspended(&suspended, entry) {
                        continue;
                    }
                    let op = match &entry.callback {
                        PipelineCallback::Constant(op) => Some(*op),
                        PipelineCallback::Override { priority, weak, cb } => {
                            let _crumb = fablex_bridge_api::breadcrumbs::CrumbGuard::enter_global(
                                fablex_bridge_api::breadcrumbs::Boundary::PipelineHandler,
                                fablex_bridge_api::breadcrumbs::Mark {
                                    mod_ix: u16::try_from(entry.load_index)
                                        .unwrap_or(fablex_bridge_api::breadcrumbs::MOD_CORE),
                                    site: entry.site_id,
                                    frame: fablex_bridge_api::breadcrumbs::current_frame(),
                                    t_us: fablex_bridge_api::breadcrumbs::now_us(),
                                    arg: entry.phase as u64,
                                },
                            );
                            cb(ctx, base).map(|value| Op::Override {
                                value,
                                priority: *priority,
                                weak: *weak,
                            })
                        }
                        PipelineCallback::Add(cb) => {
                            let _crumb = fablex_bridge_api::breadcrumbs::CrumbGuard::enter_global(
                                fablex_bridge_api::breadcrumbs::Boundary::PipelineHandler,
                                fablex_bridge_api::breadcrumbs::Mark {
                                    mod_ix: u16::try_from(entry.load_index)
                                        .unwrap_or(fablex_bridge_api::breadcrumbs::MOD_CORE),
                                    site: entry.site_id,
                                    frame: fablex_bridge_api::breadcrumbs::current_frame(),
                                    t_us: fablex_bridge_api::breadcrumbs::now_us(),
                                    arg: entry.phase as u64,
                                },
                            );
                            cb(ctx, base).map(Op::Add)
                        }
                        PipelineCallback::Multiply(cb) => {
                            let _crumb = fablex_bridge_api::breadcrumbs::CrumbGuard::enter_global(
                                fablex_bridge_api::breadcrumbs::Boundary::PipelineHandler,
                                fablex_bridge_api::breadcrumbs::Mark {
                                    mod_ix: u16::try_from(entry.load_index)
                                        .unwrap_or(fablex_bridge_api::breadcrumbs::MOD_CORE),
                                    site: entry.site_id,
                                    frame: fablex_bridge_api::breadcrumbs::current_frame(),
                                    t_us: fablex_bridge_api::breadcrumbs::now_us(),
                                    arg: entry.phase as u64,
                                },
                            );
                            cb(ctx, base).map(Op::Multiply)
                        }
                        PipelineCallback::Clamp(cb) => {
                            let _crumb = fablex_bridge_api::breadcrumbs::CrumbGuard::enter_global(
                                fablex_bridge_api::breadcrumbs::Boundary::PipelineHandler,
                                fablex_bridge_api::breadcrumbs::Mark {
                                    mod_ix: u16::try_from(entry.load_index)
                                        .unwrap_or(fablex_bridge_api::breadcrumbs::MOD_CORE),
                                    site: entry.site_id,
                                    frame: fablex_bridge_api::breadcrumbs::current_frame(),
                                    t_us: fablex_bridge_api::breadcrumbs::now_us(),
                                    arg: entry.phase as u64,
                                },
                            );
                            cb(ctx, base).map(|(min, max)| Op::Clamp { min, max })
                        }
                        PipelineCallback::Validate(_) | PipelineCallback::PostCommit(_) => None,
                    };

                    let Some(mut op) = op else {
                        continue;
                    };
                    if let Err(rej) = op.check() {
                        rejected_operands.push((Arc::clone(&entry.mod_id), rej));
                        continue;
                    }

                    let mut load_index = entry.load_index;
                    if let Some(pinned) = pinned_winner {
                        if let Op::Override {
                            priority,
                            weak: false,
                            ..
                        } = &mut op
                        {
                            if entry.mod_id.as_ref() == pinned {
                                *priority = i32::MAX;
                                load_index = u32::MAX;
                            } else {
                                *priority = (*priority).min(i32::MAX - 1);
                            }
                        }
                    }

                    let contrib = PhasedContribution {
                        owner: entry.mod_id.as_ref(),
                        load_index,
                        op,
                    };

                    if spill.is_empty() && stack_len < STACK_CONTRIBUTION_CAP {
                        stack_buf[stack_len] = contrib;
                        stack_len += 1;
                    } else {
                        if spill.is_empty() {
                            spill.reserve(STACK_CONTRIBUTION_CAP * 2);
                            spill.extend_from_slice(&stack_buf[..stack_len]);
                        }
                        spill.push(contrib);
                    }
                }
            }
        } // `_pure_guard` dropped here — PostCommit is allowed to act.

        if let Some((veto_mod, reason)) = vetoed {
            let res = Resolution {
                value: base,
                flags: 0,
                override_by: None,
                override_rival: None,
            };
            let trace = if tracing_on {
                let chain = format!("base({base}) -> vetoed by {veto_mod} ({reason})");
                self.record_trace(
                    seam,
                    base,
                    base,
                    Some((veto_mod.clone(), reason.clone())),
                    0,
                    &chain,
                );
                Some(chain)
            } else {
                None
            };
            return PipelineOutcome {
                value: base,
                base,
                resolution: res,
                vetoed: Some((veto_mod, reason)),
                reentrant: false,
                override_winner: None,
                override_rival: None,
                rejected_operands,
                trace,
            };
        }

        let slice: &mut [PhasedContribution<'_>] = if spill.is_empty() {
            &mut stack_buf[..stack_len]
        } else {
            spill.as_mut_slice()
        };

        let (res, trace) = if tracing_on {
            let mut fixed = FixedTrace::<64>::default();
            let res = resolve(base, domain, slice, Some(&mut fixed));
            let chain = format_chain(base, slice, &fixed, &res);
            self.record_trace(seam, base, res.value, None, res.flags, &chain);
            (res, Some(chain))
        } else {
            (resolve(base, domain, slice, None), None)
        };

        // Resolve Arc<str> owner references from `entries` (zero heap allocation).
        let find_owner = |idx: Option<usize>| -> Option<Arc<str>> {
            let name = slice[idx?].owner;
            entries
                .iter()
                .find(|e| e.mod_id.as_ref() == name)
                .map(|e| Arc::clone(&e.mod_id))
        };
        let override_winner = find_owner(res.override_by);
        let override_rival = find_owner(res.override_rival);

        let outcome = PipelineOutcome {
            value: res.value,
            base,
            resolution: res,
            vetoed: None,
            reentrant: false,
            override_winner,
            override_rival,
            rejected_operands,
            trace,
        };

        // Phase 5: PostCommit observers (pure phase already exited; side effects permitted).
        for entry in entries.iter() {
            if entry.phase != Phase::PostCommit {
                continue;
            }
            if is_suspended(&suspended, entry) {
                continue;
            }
            if let PipelineCallback::PostCommit(cb) = &entry.callback {
                let _crumb = fablex_bridge_api::breadcrumbs::CrumbGuard::enter_global(
                    fablex_bridge_api::breadcrumbs::Boundary::PipelineHandler,
                    fablex_bridge_api::breadcrumbs::Mark {
                        mod_ix: u16::try_from(entry.load_index)
                            .unwrap_or(fablex_bridge_api::breadcrumbs::MOD_CORE),
                        site: entry.site_id,
                        frame: fablex_bridge_api::breadcrumbs::current_frame(),
                        t_us: fablex_bridge_api::breadcrumbs::now_us(),
                        arg: entry.phase as u64,
                    },
                );
                cb(ctx, &outcome);
            }
        }

        outcome
    }

    fn record_trace(
        &self,
        seam: &str,
        base: f64,
        final_value: f64,
        vetoed: Option<(String, String)>,
        flags: u8,
        chain: &str,
    ) {
        let seq = self.next_trace_seq.fetch_add(1, Ordering::Relaxed);
        let mut guard = self.traces.lock().unwrap_or_else(|e| e.into_inner());
        let ring = guard
            .entry(seam.to_owned())
            .or_insert_with(|| VecDeque::with_capacity(MAX_TRACES_PER_SEAM));
        if ring.len() >= MAX_TRACES_PER_SEAM {
            ring.pop_front();
        }
        ring.push_back(PipelineTraceEntry {
            seq,
            seam: seam.to_owned(),
            base,
            final_value,
            vetoed,
            flags,
            chain: chain.to_owned(),
        });
    }

    fn without(table: &SeamTable, remove: impl Fn(&PipelineEntry) -> bool) -> (SeamTable, usize) {
        let mut next = SeamTable::new();
        let mut removed = 0usize;
        for (seam, list) in table {
            let hits = list.iter().filter(|e| remove(e)).count();
            if hits == 0 {
                next.insert(seam.clone(), Arc::clone(list));
                continue;
            }
            removed += hits;
            if hits < list.len() {
                let kept: Vec<PipelineEntry> =
                    list.iter().filter(|e| !remove(e)).cloned().collect();
                next.insert(seam.clone(), Arc::new(kept));
            }
        }
        (next, removed)
    }

    /// Atomically detaches one handle, returning `true` if it was present.
    pub fn detach_handle(&self, handle: PipelineHandle) -> bool {
        let mut removed = false;
        self.table.rcu(|current| {
            let (next, n) = Self::without(current, |e| e.handle == handle);
            removed = n > 0;
            next
        });
        removed
    }

    /// Atomically detaches every handler and constant owned by `mod_id` across all seams.
    ///
    /// Returns the number of detached entries.
    pub fn detach_mod(&self, mod_id: &str) -> usize {
        self.update_suspension(mod_id, |s| *s = Suspension::default());
        self.detach_owned(mod_id, |_| true)
    }

    /// Atomically detaches the entries that one part of `mod_id` registered, across all seams.
    ///
    /// Returns the number of detached entries.
    pub fn detach_side(&self, mod_id: &str, side: ModSide) -> usize {
        self.set_side_suspended(mod_id, side, false);
        self.detach_owned(mod_id, |e| e.side == side)
    }

    fn detach_owned(&self, mod_id: &str, matches: impl Fn(&PipelineEntry) -> bool) -> usize {
        let mut removed = 0usize;
        self.table.rcu(|current| {
            let (next, n) = Self::without(current, |e| e.mod_id.as_ref() == mod_id && matches(e));
            removed = n;
            next
        });
        removed
    }

    /// Waits up to `limit` until no evaluation is running that could still use an entry
    /// detached before. The game can evaluate a seam on any thread, so code that goes away
    /// (a plugin's DLL) must wait for this first. Returns `false` when time ran out.
    ///
    /// Inside a handler this returns `false` at once: it would wait for itself.
    #[must_use]
    pub fn wait_idle(&self, limit: Duration) -> bool {
        if ACTIVE_SEAMS.with(|cell| cell.borrow().depth > 0) {
            return false;
        }
        // Pairs with the counter in `evaluate`: it counts first and then reads the table.
        std::sync::atomic::fence(Ordering::SeqCst);
        let start = Instant::now();
        while self.running.load(Ordering::SeqCst) > 0 {
            if start.elapsed() >= limit {
                return false;
            }
            std::thread::sleep(Duration::from_micros(200));
        }
        true
    }

    /// `true` when a value of `seam` matters to somebody: it has an entry, or its trace is
    /// switched on ([`Self::set_seam_traced`]).
    #[must_use]
    pub fn is_wanted(&self, seam: &str) -> bool {
        self.count_for(seam) > 0 || self.traced_seams.load().contains(seam)
    }

    /// Returns the number of entries registered on `seam`.
    #[must_use]
    pub fn count_for(&self, seam: &str) -> usize {
        self.table.load().get(seam).map_or(0, |l| l.len())
    }

    /// Returns the total number of entries registered across all seams.
    #[must_use]
    pub fn total_count(&self) -> usize {
        self.table.load().values().map(|l| l.len()).sum()
    }

    /// Returns the total number of entries currently owned by `mod_id` across all seams.
    #[must_use]
    pub fn count_for_mod(&self, mod_id: &str) -> usize {
        self.table
            .load()
            .values()
            .flat_map(|l| l.iter())
            .filter(|e| e.mod_id.as_ref() == mod_id)
            .count()
    }

    /// Clears every entry from the registry atomically.
    pub fn clear(&self) {
        self.table.store(Arc::new(BTreeMap::new()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fablex_bridge_api::seams::{ensure_not_in_pure_phase, is_in_pure_phase};
    use fablex_bridge_api::value_pipeline::{
        FLAG_CLAMP_CROSSED, FLAG_NON_FINITE, FLAG_OVERRIDE_SHADOWED, FLAG_OVERRIDE_TIE,
    };
    use fablex_bridge_api::HookPoint;
    use std::sync::atomic::AtomicUsize;

    fn ctx() -> HookContext {
        HookContext::new(HookPoint::PriceCalc)
    }

    #[test]
    fn order_independent_evaluation_and_post_commit() {
        let reg = PipelineRegistry::new();
        reg.set_load_order(&["mod_a".into(), "mod_b".into(), "mod_c".into()]);

        reg.register(
            "mod_a",
            "economy.price",
            PipelineCallback::Multiply(Arc::new(|_, _| Some(1.2))),
        )
        .unwrap();
        reg.register(
            "mod_b",
            "economy.price",
            PipelineCallback::Add(Arc::new(|_, _| Some(10.0))),
        )
        .unwrap();
        reg.register_constant(
            "mod_c",
            "economy.price",
            Op::Clamp {
                min: None,
                max: Some(40.0),
            },
        )
        .unwrap();

        let observed = Arc::new(Mutex::new(None::<f64>));
        let observed_clone = Arc::clone(&observed);
        reg.register(
            "mod_obs",
            "economy.price",
            PipelineCallback::PostCommit(Arc::new(move |_, out| {
                // PostCommit must NOT be in a pure phase.
                assert!(!is_in_pure_phase());
                *observed_clone.lock().unwrap() = Some(out.value);
            })),
        )
        .unwrap();

        // (25 + 10) * 1.2 = 42 -> clamped to 40.
        let out = reg.evaluate("economy.price", 25.0, &ctx());
        assert_eq!(out.value, 40.0);
        assert_eq!(*observed.lock().unwrap(), Some(40.0));

        // Flip load order: result is identical.
        reg.set_load_order(&["mod_c".into(), "mod_b".into(), "mod_a".into()]);
        let out2 = reg.evaluate("economy.price", 25.0, &ctx());
        assert_eq!(out2.value, 40.0);
    }

    #[test]
    fn rule_7_purity_guard_active_during_pure_phases_and_cleared_in_post_commit() {
        let reg = PipelineRegistry::new();
        let refused_in_add = Arc::new(AtomicBool::new(false));
        let refused_clone = Arc::clone(&refused_in_add);
        reg.register(
            "mod_a",
            "economy.price",
            PipelineCallback::Add(Arc::new(move |_, _| {
                if ensure_not_in_pure_phase("actuator.give_item").is_err() {
                    refused_clone.store(true, Ordering::Relaxed);
                }
                Some(5.0)
            })),
        )
        .unwrap();

        let allowed_in_post = Arc::new(AtomicBool::new(false));
        let post_clone = Arc::clone(&allowed_in_post);
        reg.register(
            "mod_a",
            "economy.price",
            PipelineCallback::PostCommit(Arc::new(move |_, _| {
                if ensure_not_in_pure_phase("actuator.give_item").is_ok() {
                    post_clone.store(true, Ordering::Relaxed);
                }
            })),
        )
        .unwrap();

        let out = reg.evaluate("economy.price", 10.0, &ctx());
        assert_eq!(out.value, 15.0);
        assert!(refused_in_add.load(Ordering::Relaxed));
        assert!(allowed_in_post.load(Ordering::Relaxed));
        assert!(!is_in_pure_phase());
    }

    #[test]
    fn rule_8_undeclared_override_refused_and_pinned_winner_honored() {
        let reg = PipelineRegistry::new();
        reg.set_load_order(&["mod_a".into(), "mod_b".into()]);

        // Undeclared override fails with FX-E252 error.
        let err = reg
            .register_constant(
                "mod_a",
                "economy.price",
                Op::Override {
                    value: 50.0,
                    priority: 0,
                    weak: false,
                },
            )
            .unwrap_err();
        assert!(matches!(err, PipelineError::UndeclaredOverride { .. }));

        // Declare both mods.
        reg.set_declared_overrides("mod_a", ["economy.price"]);
        reg.set_declared_overrides("mod_b", ["economy.price"]);

        reg.register_constant(
            "mod_a",
            "economy.price",
            Op::Override {
                value: 50.0,
                priority: 0,
                weak: false,
            },
        )
        .unwrap();
        reg.register_constant(
            "mod_b",
            "economy.price",
            Op::Override {
                value: 80.0,
                priority: 0,
                weak: false,
            },
        )
        .unwrap();

        // Without pinned winner: later in load order (mod_b) wins as a tie.
        let tie = reg.evaluate("economy.price", 10.0, &ctx());
        assert_eq!(tie.value, 80.0);
        assert_eq!(tie.resolution.flags, FLAG_OVERRIDE_TIE);
        assert_eq!(tie.override_winner.as_deref(), Some("mod_b"));
        assert_eq!(tie.override_rival.as_deref(), Some("mod_a"));

        // Pin mod_a via [pipelines.winners]: mod_a wins cleanly (shadowed, not a tie).
        let mut winners = BTreeMap::new();
        winners.insert("economy.price".to_owned(), "mod_a".to_owned());
        reg.set_pinned_winners(winners);
        let pinned = reg.evaluate("economy.price", 10.0, &ctx());
        assert_eq!(pinned.value, 50.0);
        assert_eq!(pinned.resolution.flags, FLAG_OVERRIDE_SHADOWED);
        assert_eq!(pinned.override_winner.as_deref(), Some("mod_a"));
        assert_eq!(pinned.override_rival.as_deref(), Some("mod_b"));
    }

    #[test]
    fn rule_9_validate_only_on_vetoable_seams_and_short_circuits() {
        let reg = PipelineRegistry::new();

        // economy.job_reward is NOT vetoable.
        let err = reg
            .register(
                "mod_a",
                "economy.job_reward",
                PipelineCallback::Validate(Arc::new(|_, _| ValidateDecision::Allow)),
            )
            .unwrap_err();
        assert!(matches!(err, PipelineError::NotVetoable { .. }));

        // economy.price IS vetoable.
        let post_calls = Arc::new(AtomicUsize::new(0));
        let post_clone = Arc::clone(&post_calls);
        reg.register(
            "mod_a",
            "economy.price",
            PipelineCallback::Validate(Arc::new(|_, _| {
                assert!(is_in_pure_phase());
                ValidateDecision::Veto("The shop is closed".to_owned())
            })),
        )
        .unwrap();
        reg.register_constant("mod_b", "economy.price", Op::Add(100.0))
            .unwrap();
        reg.register(
            "mod_obs",
            "economy.price",
            PipelineCallback::PostCommit(Arc::new(move |_, _| {
                post_clone.fetch_add(1, Ordering::Relaxed);
            })),
        )
        .unwrap();

        let out = reg.evaluate("economy.price", 25.0, &ctx());
        assert_eq!(out.value, 25.0);
        assert_eq!(
            out.vetoed,
            Some(("mod_a".to_owned(), "The shop is closed".to_owned()))
        );
        assert_eq!(post_calls.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn rule_10_invalid_operands_rejected_at_entry_and_return() {
        let reg = PipelineRegistry::new();
        assert!(matches!(
            reg.register_constant("mod_a", "economy.price", Op::Add(f64::NAN)),
            Err(PipelineError::RejectedOperand(Rejected::NonFinite))
        ));

        reg.register(
            "bad_mod",
            "economy.price",
            PipelineCallback::Add(Arc::new(|_, _| Some(f64::INFINITY))),
        )
        .unwrap();
        reg.register_constant("good_mod", "economy.price", Op::Add(5.0))
            .unwrap();

        let out = reg.evaluate("economy.price", 20.0, &ctx());
        assert_eq!(out.value, 25.0);
        assert_eq!(out.rejected_operands.len(), 1);
        assert_eq!(out.rejected_operands[0].0.as_ref(), "bad_mod");
        assert_eq!(out.rejected_operands[0].1, Rejected::NonFinite);
    }

    #[test]
    fn rule_11_reentrant_evaluation_returns_base_and_flags_reentrant() {
        let reg = Arc::new(PipelineRegistry::new());
        let reg_clone = Arc::clone(&reg);
        let inner_seen = Arc::new(Mutex::new(None::<(f64, bool)>));
        let inner_clone = Arc::clone(&inner_seen);

        reg.register(
            "mod_reent",
            "economy.price",
            PipelineCallback::Add(Arc::new(move |c, _| {
                let inner = reg_clone.evaluate("economy.price", 99.0, c);
                *inner_clone.lock().unwrap() = Some((inner.value, inner.reentrant));
                Some(5.0)
            })),
        )
        .unwrap();

        let out = reg.evaluate("economy.price", 20.0, &ctx());
        assert!(!out.reentrant);
        assert_eq!(out.value, 25.0);
        assert_eq!(*inner_seen.lock().unwrap(), Some((99.0, true)));
    }

    #[test]
    fn rule_12_tracing_records_bounded_ring_when_enabled() {
        let reg = PipelineRegistry::new();
        reg.register_constant("fees", "economy.price", Op::Add(10.0))
            .unwrap();
        reg.register_constant("economy", "economy.price", Op::Multiply(1.2))
            .unwrap();

        // Off by default.
        let out = reg.evaluate("economy.price", 25.0, &ctx());
        assert!(out.trace.is_none());
        assert!(reg.recent_traces("economy.price", 10).is_empty());

        // Turn tracing on for economy.price.
        reg.set_seam_traced("economy.price", true);
        let out = reg.evaluate("economy.price", 25.0, &ctx());
        assert_eq!(
            out.trace.as_deref(),
            Some("base(25) -> fees(+10) -> economy(*1.2) = 42")
        );
        let traces = reg.recent_traces("economy.price", 5);
        assert_eq!(traces.len(), 1);
        assert_eq!(
            traces[0].chain,
            "base(25) -> fees(+10) -> economy(*1.2) = 42"
        );
    }

    #[test]
    fn suspension_skips_without_detaching_and_detach_mod_removes_all() {
        let reg = PipelineRegistry::new();
        let h1 = reg
            .register_constant("mod_a", "economy.price", Op::Add(10.0))
            .unwrap();
        let _h2 = reg
            .register_constant("mod_b", "economy.price", Op::Add(5.0))
            .unwrap();

        assert_eq!(reg.evaluate("economy.price", 20.0, &ctx()).value, 35.0);

        reg.set_mod_suspended("mod_a", true);
        assert_eq!(reg.evaluate("economy.price", 20.0, &ctx()).value, 25.0);
        assert_eq!(reg.count_for_mod("mod_a"), 1);

        reg.set_mod_suspended("mod_a", false);
        assert_eq!(reg.evaluate("economy.price", 20.0, &ctx()).value, 35.0);

        assert!(reg.detach_handle(h1));
        assert!(!reg.detach_handle(h1));
        assert_eq!(reg.evaluate("economy.price", 20.0, &ctx()).value, 25.0);

        assert_eq!(reg.detach_mod("mod_b"), 1);
        assert_eq!(reg.total_count(), 0);
    }

    #[test]
    fn each_side_of_a_mod_is_suspended_on_its_own() {
        let reg = PipelineRegistry::new();
        for (side, delta) in [(ModSide::Lua, 1.0), (ModSide::Native, 10.0)] {
            reg.register_from(
                side,
                "mod_a",
                "economy.price",
                PipelineCallback::Constant(Op::Add(delta)),
            )
            .unwrap();
        }
        let value = || reg.evaluate("economy.price", 0.0, &ctx()).value;
        assert_eq!(value(), 11.0);

        reg.set_side_suspended("mod_a", ModSide::Native, true);
        assert_eq!(value(), 1.0, "the scripts are healthy");
        reg.set_mod_suspended("mod_a", true);
        assert_eq!(value(), 0.0);
        reg.set_side_suspended("mod_a", ModSide::Native, false);
        assert_eq!(value(), 0.0, "the whole mod is still off");
        reg.set_side_suspended("mod_a", ModSide::Lua, true);
        reg.set_mod_suspended("mod_a", false);
        assert_eq!(value(), 10.0, "the scripts are still suspended");
        reg.detach_side("mod_a", ModSide::Native);
        assert_eq!(value(), 0.0, "cleaning up the plugin resumes nothing");
        reg.set_side_suspended("mod_a", ModSide::Lua, false);
        assert_eq!(value(), 1.0);
    }

    #[test]
    fn handlers_get_the_base_value() {
        let reg = PipelineRegistry::new();
        reg.register(
            "mod_a",
            "economy.price",
            PipelineCallback::Add(Arc::new(|_, base| Some(base * 2.0))),
        )
        .unwrap();
        assert_eq!(reg.evaluate("economy.price", 5.0, &ctx()).value, 15.0);
    }

    #[test]
    fn spills_cleanly_past_stack_cap_of_32() {
        let reg = PipelineRegistry::new();
        for i in 0..40 {
            reg.register_constant(format!("mod_{i:02}"), "economy.price", Op::Add(1.0))
                .unwrap();
        }
        let out = reg.evaluate("economy.price", 10.0, &ctx());
        assert_eq!(out.value, 50.0);
        assert_eq!(
            out.resolution.flags & (FLAG_CLAMP_CROSSED | FLAG_NON_FINITE),
            0
        );
    }

    #[test]
    fn a_detached_handler_is_waited_for_on_other_threads() {
        let reg = PipelineRegistry::new();
        assert!(reg.wait_idle(Duration::ZERO));
        assert!(!reg.is_wanted("combat.damage"));
        reg.set_seam_traced("combat.damage", true);
        assert!(reg.is_wanted("combat.damage"));

        let (entered, wait_entered) = std::sync::mpsc::channel();
        let (release, wait_release) = std::sync::mpsc::channel::<()>();
        let wait_release = Mutex::new(wait_release);
        let slow = PipelineCallback::Add(Arc::new(move |_, _| {
            entered.send(()).unwrap();
            wait_release.lock().unwrap().recv().unwrap();
            None
        }));
        reg.register("slow", "combat.damage", slow).unwrap();
        std::thread::scope(|s| {
            s.spawn(|| reg.evaluate("combat.damage", 1.0, &ctx()));
            wait_entered.recv().unwrap();
            assert_eq!(reg.detach_mod("slow"), 1);
            assert!(!reg.wait_idle(Duration::from_millis(5)), "it still runs");
            release.send(()).unwrap();
            assert!(reg.wait_idle(Duration::from_secs(10)));
        });
    }

    #[test]
    fn a_handler_that_waits_for_itself_is_told_no() {
        let reg = Arc::new(PipelineRegistry::new());
        let (inner, answer) = (Arc::clone(&reg), Arc::new(AtomicBool::new(true)));
        let told = Arc::clone(&answer);
        let cb = PipelineCallback::Add(Arc::new(move |_, _| {
            told.store(inner.wait_idle(Duration::from_secs(60)), Ordering::SeqCst);
            None
        }));
        reg.register("self", "combat.damage", cb).unwrap();
        let _ = reg.evaluate("combat.damage", 1.0, &ctx());
        assert!(!answer.load(Ordering::SeqCst));
    }
}
