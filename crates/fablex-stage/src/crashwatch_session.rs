//! The crashwatch session of the active runtime.
//!
//! On `[core] runtime = "fablex"` crash reports come from FableExt's own crashwatch
//! ([`crate::crash_protocol`]). On `"sledgehammer"` they come from `sledgehammer-seh`'s
//! crashwatch, set up here the FableExt way:
//!
//! - The watcher is the same `fablex-crashwatch.exe`, found next to `fablex_core.dll`,
//!   in `FableExtMods/_bin/` or next to the game EXE. It tells the two sessions apart by
//!   the shared-memory name: a Sledgehammer session's starts with
//!   [`SLEDGEHAMMER_SESSION_NAME`] (see [`is_sledgehammer_shm`]). So the install layout
//!   is the same on both runtimes.
//! - Statuses map to FableExt's codes ([`fx_status_label`]): a crash is `FX-E405`, a
//!   watcher that could not start is `FX-W406`, as on the `fablex` path.
//! - Snapshots keep their file names: `load_order.json`, `mod_graph.json`,
//!   `domains.json` and `environment.json`.
//! - Causal breadcrumbs (`causal.json`, `fablex.causal-summary/1`) are attached identically
//!   on both runtimes: `WinBreadcrumbSession::start_for_current_pid()` creates the
//!   PID-keyed mapping (`default_pid_mapping_name(pid)`), which `fablex-crashwatch.exe`
//!   opens on the Sledgehammer path via `attach_causal_to_sledgehammer_bundle()` without
//!   needing an extra CLI flag in `sledgehammer_seh::crashwatch::Config`.
//!
//! One difference shows in the report: Sledgehammer's `attribution.json` names the
//! faulting mod in `owner` where FableExt's writes `mod_id`. `fablex doctor` reads both.

use std::path::Path;

use crate::CoreRuntime;

#[cfg(windows)]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(windows)]
use crate::crash_protocol::win_host::CrashWatchSession;
#[cfg(windows)]
use crate::inprocess_crash::win_inproc::InProcessCrashSession;

/// Name of a Sledgehammer crashwatch session started by FableExt. Its kernel objects are
/// `Local\FableExtShCrashShm_<pid>_<nonce>` and so on, which FableExt's own session
/// (`Local\FableExtCrashShm_…`) never matches.
pub const SLEDGEHAMMER_SESSION_NAME: &str = "FableExtSh";

/// The watcher both runtimes spawn.
pub const WATCHER_EXE: &str = "fablex-crashwatch.exe";

/// Set while a Sledgehammer crashwatch session has an external `fablex-crashwatch.exe`
/// available; when `false`, the attributor falls back to the built-in in-process writer.
#[cfg(windows)]
static SLEDGEHAMMER_EXTERNAL_WATCHER: AtomicBool = AtomicBool::new(false);

/// Whether a watcher's `--shm` name belongs to a Sledgehammer session.
#[must_use]
pub fn is_sledgehammer_shm(shm_name: &str) -> bool {
    let base = shm_name.rsplit('\\').next().unwrap_or(shm_name);
    base.strip_prefix(SLEDGEHAMMER_SESSION_NAME)
        .is_some_and(|rest| rest.starts_with("CrashShm_"))
}

/// Maps a Sledgehammer [`CrashStatus`](sledgehammer_seh::crashwatch::CrashStatus) to the
/// code FableExt shows players. Runs on the crash path: returns constants only.
#[must_use]
pub fn fx_status_label(status: sledgehammer_seh::crashwatch::CrashStatus) -> &'static str {
    use sledgehammer_seh::crashwatch::CrashStatus;
    match status {
        CrashStatus::WatcherUnavailable => "FX-W406",
        // FableExt reports every crash as FX-E405, naming the mod when one is known.
        CrashStatus::None
        | CrashStatus::GuardedFault
        | CrashStatus::UnhandledFault
        | CrashStatus::AttributionCleared => "FX-E405",
    }
}

/// Snapshot file names, in slot order.
pub const SNAPSHOT_NAMES: [&str; 4] = [
    "load_order.json",
    "mod_graph.json",
    "domains.json",
    "environment.json",
];

/// A running crashwatch session on either runtime, paired with the Stage 0 shared-memory
/// breadcrumb mapping (`F-52`) and built-in in-process crash fallback.
#[derive(Debug)]
pub(crate) struct CrashWatch {
    #[cfg(windows)]
    inner: CrashWatchInner,
    #[cfg(windows)]
    inprocess: InProcessCrashSession,
    #[cfg(windows)]
    _breadcrumbs: Option<crate::causal::win_shm::WinBreadcrumbSession>,
    #[cfg(not(windows))]
    _marker: (),
}

#[cfg(windows)]
#[derive(Debug)]
enum CrashWatchInner {
    /// FableExt's own crashwatch.
    Fablex(CrashWatchSession),
    /// Sledgehammer's crashwatch.
    Sledgehammer(sledgehammer_seh::crashwatch::Session),
}

#[cfg(windows)]
impl Drop for CrashWatch {
    fn drop(&mut self) {
        if matches!(self.inner, CrashWatchInner::Sledgehammer(_)) {
            SLEDGEHAMMER_EXTERNAL_WATCHER.store(false, Ordering::Release);
        }
    }
}

impl CrashWatch {
    /// Starts crashwatch for `runtime`, writing reports into `crash_reports_dir`.
    /// `None` when the session can't be set up (or off Windows); the game still runs.
    #[must_use]
    pub fn start(runtime: CoreRuntime, crash_reports_dir: &Path) -> Option<Self> {
        #[cfg(windows)]
        {
            let breadcrumbs = crate::causal::win_shm::WinBreadcrumbSession::start_for_current_pid();
            let bc_name = breadcrumbs.as_ref().map(|b| b.mapping_name().to_owned());
            let inprocess = InProcessCrashSession::start(crash_reports_dir);
            if !runtime.runs_on_sledgehammer(crate::SledgehammerPart::Crashwatch) {
                return CrashWatchSession::start(crash_reports_dir, bc_name.as_deref()).map(
                    |session| Self {
                        inner: CrashWatchInner::Fablex(session),
                        inprocess,
                        _breadcrumbs: breadcrumbs,
                    },
                );
            }
            let has_external = crate::crash_protocol::win_host::locate_crashwatch_exe().is_some();
            SLEDGEHAMMER_EXTERNAL_WATCHER.store(has_external, Ordering::Release);
            match sledgehammer_seh::crashwatch::Session::start(&sledgehammer_config(
                crash_reports_dir,
            )) {
                Ok(session) => Some(Self {
                    inner: CrashWatchInner::Sledgehammer(session),
                    inprocess,
                    _breadcrumbs: breadcrumbs,
                }),
                Err(e) => {
                    SLEDGEHAMMER_EXTERNAL_WATCHER.store(false, Ordering::Release);
                    tracing::warn!("crashwatch did not start: {e}");
                    None
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (runtime, crash_reports_dir);
            None
        }
    }

    /// Replaces the four snapshots that go into every report.
    pub fn update_snapshots(&self, load_order: &str, mod_graph: &str, domains: &str, env: &str) {
        #[cfg(windows)]
        {
            self.inprocess
                .update_snapshots(load_order, mod_graph, domains, env);
            match &self.inner {
                CrashWatchInner::Fablex(s) => {
                    s.update_snapshots(load_order, mod_graph, domains, env)
                }
                CrashWatchInner::Sledgehammer(s) => {
                    for (slot, (name, contents)) in SNAPSHOT_NAMES
                        .iter()
                        .zip([load_order, mod_graph, domains, env])
                        .enumerate()
                    {
                        if let Err(e) = s.set_snapshot(slot, name, contents) {
                            tracing::warn!("crash report snapshot {name} not stored: {e}");
                        }
                    }
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (load_order, mod_graph, domains, env);
        }
    }

    /// Adds a line to the report's recent log. Allocation-free and lock-free.
    pub fn push_log(&self, line: &str) {
        #[cfg(windows)]
        {
            self.inprocess.push_log(line);
            match &self.inner {
                CrashWatchInner::Fablex(s) => s.push_log(line),
                CrashWatchInner::Sledgehammer(s) => s.push_log(line),
            }
        }
        #[cfg(not(windows))]
        {
            let _ = line;
        }
    }

    /// Puts the unhandled-exception filter back on top if the game replaced it.
    /// Returns `true` when it took the slot back.
    #[must_use]
    pub fn reassert_filter(&self) -> bool {
        #[cfg(windows)]
        match &self.inner {
            CrashWatchInner::Fablex(s) => s.reassert_filter(),
            CrashWatchInner::Sledgehammer(s) => s.reassert_filter(),
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
}

/// Attributor hook for Sledgehammer crashwatch: leaves attribution intact and, when
/// `fablex-crashwatch.exe` is not installed, flushes logs and writes the built-in
/// allocation-free in-process crash bundle.
#[cfg(windows)]
fn sledgehammer_crash_attributor(
    ctx: &sledgehammer_seh::crashwatch::FaultContext<'_>,
    attribution: &mut sledgehammer_seh::crashwatch::Attribution,
) {
    if !SLEDGEHAMMER_EXTERNAL_WATCHER.load(Ordering::Acquire)
        && crate::crash_protocol::win_host::is_fatal_code(ctx.exception_code)
    {
        crate::runtime_log::flush_crash_best_effort();
        crate::inprocess_crash::win_inproc::capture_sledgehammer_fault(
            attribution.owner(),
            attribution.site(),
            "FX-E405",
            ctx.exception_code,
            ctx.exception_address as u64,
            ctx.thread_id,
        );
    }
}

/// Sledgehammer's crashwatch configured the FableExt way (see the module docs).
#[cfg(windows)]
fn sledgehammer_config(crash_reports_dir: &Path) -> sledgehammer_seh::crashwatch::Config {
    let mut config = sledgehammer_seh::crashwatch::Config::new(crash_reports_dir);
    config.name = SLEDGEHAMMER_SESSION_NAME;
    config.watcher_exe = WATCHER_EXE;
    config.status_label = fx_status_label;
    config.attributor = Some(sledgehammer_crash_attributor);
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        config.search_dirs = vec![dir.join("FableExtMods").join("_bin")];
    }
    config
}

#[cfg(test)]
mod tests {
    use sledgehammer_seh::crashwatch::{CrashStatus, SNAPSHOT_SLOTS, STATUS_LABEL_BYTES};

    use super::*;

    #[test]
    fn watcher_tells_sessions_apart() {
        assert!(is_sledgehammer_shm(r"Local\FableExtShCrashShm_1234_5678"));
        assert!(is_sledgehammer_shm("FableExtShCrashShm_1_2"));
        assert!(!is_sledgehammer_shm(r"Local\FableExtCrashShm_1234_5678"));
        assert!(!is_sledgehammer_shm(r"Local\SledgehammerCrashShm_1_2"));
        assert!(!is_sledgehammer_shm(r"Local\FableExtShCrashTrig_1_2"));
        assert!(!is_sledgehammer_shm(""));
    }

    #[test]
    fn session_name_is_a_valid_kernel_prefix() {
        // Sledgehammer keeps only ASCII letters and digits of the name.
        assert!(SLEDGEHAMMER_SESSION_NAME
            .chars()
            .all(|c| c.is_ascii_alphanumeric()));
    }

    #[test]
    fn statuses_map_to_fablex_codes() {
        assert_eq!(fx_status_label(CrashStatus::GuardedFault), "FX-E405");
        assert_eq!(fx_status_label(CrashStatus::UnhandledFault), "FX-E405");
        assert_eq!(fx_status_label(CrashStatus::AttributionCleared), "FX-E405");
        assert_eq!(fx_status_label(CrashStatus::WatcherUnavailable), "FX-W406");
        for status in [CrashStatus::None, CrashStatus::GuardedFault] {
            assert!(fx_status_label(status).len() <= STATUS_LABEL_BYTES);
        }
    }

    #[test]
    fn snapshots_fit_sledgehammer_slots() {
        assert_eq!(SNAPSHOT_NAMES.len(), SNAPSHOT_SLOTS);
        // Same size limit as FableExt's own snapshots, so `fit_json_array` output fits.
        assert_eq!(
            crate::crash_protocol::SNAPSHOT_LIST_BYTES,
            sledgehammer_seh::crashwatch::SNAPSHOT_BYTES
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn no_session_off_windows() {
        let dir = tempfile::tempdir().unwrap();
        assert!(CrashWatch::start(CoreRuntime::Sledgehammer, dir.path()).is_none());
        assert!(CrashWatch::start(CoreRuntime::Fablex, dir.path()).is_none());
    }
}
