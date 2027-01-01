//! Boot on the Sledgehammer runtime (`[core] runtime = "sledgehammer"`).
//!
//! On this path `fablex_bootstrap` hands the stage machine to Sledgehammer's staged boot
//! ([`sledgehammer_rt::StagedBoot`]): it checks the executable filter, runs Sledgehammer's
//! single-player safety gate at Stage 0 and again before Stage 1, probes the build
//! identity, runs Stage 1 at the first `Present` (or from its fallback timer), ticks every
//! frame and shuts down at `ExitProcess`. FableExt's own work inside each stage is the same
//! code as on the `fablex` path ([`crate::runtime`]), so mods, logs, FX codes, the fablex
//! ABI and the ID table do not change.
//!
//! * The gate reads FableExt's kill switches (`FABLEX_DISABLE=1`,
//!   `_config/DISABLE_FABLEX`, `[safety] kill_switch`), `[safety] allow_store_build` and
//!   `[fablex] recon`. Its findings are logged as the usual `FX-E501`..`FX-E504` and
//!   `FX-W503` lines; an online launch flag is reported as `FX-E504`.
//! * `Present` and `ExitProcess` still arrive through `forzatech_bridge::frame`: this module
//!   sets its callbacks to forward to the staged boot, so the boot's own
//!   `sledgehammer_io::frame` registration stays off ([`USE_SLEDGEHAMMER_IO_FRAME`]). When
//!   the bridge's hooks run on `sledgehammer-io`, the bridge forwards those calls itself.
//! * A panic inside a stage is caught by the staged boot: FableExt stops for the session
//!   and logs `FX-E408`.
//!
//! This is the default. FableExt's own boot path stays compiled in as the fallback.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::Duration;

use fablex_abi::FablexStatus;
use forzatech_bridge::frame;
use forzatech_bridge::game_folder::without_redirects;
use sledgehammer_gate::GatePolicy;
use sledgehammer_gate::{GateReason, KillSwitchSource as ShKillSwitch, SafetyMode as ShMode};
use sledgehammer_rt::{
    BootError, BootEvent, BootOptions, BootStage, ExeFilter, Framework, GateProfile, Stage0Context,
    Stage1Trigger, StagedBoot, Verdict,
};
use tracing::{error, info, warn};

use crate::boot::{current_exe_file_name, is_helper_exe, BootConfig, BUILTIN_DENIED_EXES};
use crate::core_runtime::{RuntimeSelection, SledgehammerPart};
use crate::runtime::{self, ArmedStage0};
use crate::safety_gate::{
    self, KillSwitchSource, SafetyConfig, SafetyMode, SafetyReason, SafetyVerdict, KILL_SWITCH_ENV,
    KILL_SWITCH_FILE, KILL_SWITCH_TXT_FILE,
};

/// Register the staged boot with `sledgehammer_io::frame` (`BootOptions::io_callbacks`).
/// Off: `Present` and `ExitProcess` reach the boot through `forzatech_bridge::frame`, which
/// the bridge feeds on both runtimes. Turning this on as well would tick twice per frame.
pub const USE_SLEDGEHAMMER_IO_FRAME: bool = false;

/// Environment variable the proxy sets to the boot path it took (`ProxyConfig::FABLEX`).
const BOOT_PATH_ENV: &str = "FABLEX_PROXY_BOOT";

/// The staged boot of this process, once `[core] runtime = "sledgehammer"` has booted.
static BOOT: Mutex<Option<Arc<StagedBoot<FablexFramework>>>> = Mutex::new(None);

/// Set while the `ExitProcess` hook drives `StagedBoot::on_process_exit()` so
/// `FablexFramework::shutdown` runs the lightweight process-exit path (`#272`: flush
/// saves/logs, no unhooking or DLL unload) instead of full in-process teardown.
static PROCESS_EXITING: AtomicBool = AtomicBool::new(false);

/// Set across `boot.stage1()` when `TickSource::GameUpdate` triggers Stage 1 so the
/// `FX-I003` log records `"game_update"` (matching the `fablex` runtime) instead of
/// `"explicit"`.
static STAGE1_GAME_UPDATE_TRIGGER: AtomicBool = AtomicBool::new(false);

/// RAII guard that sets a process-wide boolean flag for the current scope and always
/// clears it on drop (including unwind).
struct AtomicFlagGuard(&'static AtomicBool);

impl AtomicFlagGuard {
    fn enter(flag: &'static AtomicBool) -> Self {
        flag.store(true, Ordering::Release);
        Self(flag)
    }
}

impl Drop for AtomicFlagGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Resolves the Stage 1 trigger label logged in `FX-I003`, honouring the `GameUpdate`
/// override when Stage 1 was triggered by `TickSource::GameUpdate`.
fn resolve_stage1_trigger_label(trigger: Stage1Trigger) -> &'static str {
    if STAGE1_GAME_UPDATE_TRIGGER.swap(false, Ordering::AcqRel) {
        crate::boot::TickSource::GameUpdate.as_str()
    } else {
        trigger.id()
    }
}

fn boot_slot() -> MutexGuard<'static, Option<Arc<StagedBoot<FablexFramework>>>> {
    BOOT.lock().unwrap_or_else(|e| e.into_inner())
}

/// The staged boot, while it is booted, disarmed or faulted (not after a shutdown).
fn live_boot() -> Option<Arc<StagedBoot<FablexFramework>>> {
    boot_slot()
        .as_ref()
        .filter(|b| b.stage() != BootStage::NotBooted)
        .cloned()
}

/// `true` when `_config/fablex.toml` under `mods_dir` selects the Sledgehammer runtime and
/// this build can boot on it.
#[must_use]
pub fn selected(mods_dir: &Path) -> bool {
    let parsed = std::fs::read_to_string(mods_dir.join("_config").join("fablex.toml"))
        .ok()
        .and_then(|raw| toml::from_str::<toml::Value>(&raw).ok());
    RuntimeSelection::from_config(parsed.as_ref())
        .active
        .runs_on_sledgehammer(SledgehammerPart::Boot)
}

/// Current Sledgehammer boot stage, or `None` when this process never booted on it.
#[must_use]
pub fn stage() -> Option<BootStage> {
    boot_slot().as_ref().map(|b| b.stage())
}

/// Stage 0 on the Sledgehammer runtime. Idempotent while booted.
///
/// A boot that was shut down is replaced by a fresh one (as `boot_stage0` re-runs the gate
/// on the `fablex` path); a disarmed or faulted one stays stopped until the game restarts.
pub(crate) fn stage0(mods_dir: PathBuf) -> Result<(), String> {
    let boot = {
        let mut slot = boot_slot();
        match slot.as_ref() {
            Some(b) if b.stage() != BootStage::NotBooted => Arc::clone(b),
            _ => {
                let fresh = StagedBoot::new(
                    boot_options(&mods_dir),
                    FablexFramework::new(mods_dir.clone()),
                );
                *slot = Some(Arc::clone(&fresh));
                fresh
            }
        }
    };
    boot.stage0().map_err(|e| boot_error_message(&e))?;

    frame::set_frame_callback(Some(Arc::new(|dt| {
        let _ = runtime::on_tick_from_source(crate::boot::TickSource::Present, dt);
    })));
    let weak_exit = Arc::downgrade(&boot);
    frame::set_exit_callback(Some(Arc::new(move || {
        // #272: transition StagedBoot to NotBooted using its bounded ExitProcess lock wait
        // (`on_process_exit`, max 2 s) so a stalled frame thread cannot deadlock process exit,
        // then run `process_exit_locked` (apply queued saves, dispatch on_shutdown, flush
        // logs/co-saves, skip unhooking and plugin unloading).
        if let Some(boot) = weak_exit.upgrade() {
            let _guard = AtomicFlagGuard::enter(&PROCESS_EXITING);
            boot.on_process_exit();
        } else {
            let _ = runtime::process_exit_locked();
        }
    })));
    info!("FableExt Stage 0 complete on the Sledgehammer runtime; waiting for the first Present");
    Ok(())
}

/// Stage 1 now (tools and tests). `None` when the Sledgehammer runtime is not booted.
pub(crate) fn stage1() -> Option<Result<(), String>> {
    let boot = live_boot()?;
    Some(boot.stage1().map_err(|e| boot_error_message(&e)))
}

/// One tick from `source` (`Present` or `GameUpdate`, `#271`). `None` when the Sledgehammer
/// runtime is not booted.
pub(crate) fn on_source_tick(source: crate::boot::TickSource, dt_seconds: f32) -> Option<bool> {
    let boot = live_boot()?;
    match source {
        crate::boot::TickSource::Present => {
            boot.on_present(dt_seconds);
            Some(true)
        }
        crate::boot::TickSource::GameUpdate => {
            if boot.stage() == BootStage::Stage0 {
                let _guard = AtomicFlagGuard::enter(&STAGE1_GAME_UPDATE_TRIGGER);
                let _ = boot.stage1();
            }
            let _ = boot.tick(dt_seconds);
            Some(true)
        }
    }
}

/// One manual frame. `None` when the Sledgehammer runtime is not booted.
pub(crate) fn tick(dt_seconds: f32) -> Option<FablexStatus> {
    let boot = live_boot()?;
    Some(match boot.tick(dt_seconds) {
        sledgehammer_gate::ShStatus::Ok => FablexStatus::Ok,
        sledgehammer_gate::ShStatus::NotFound => FablexStatus::ErrNotFound,
        // Disarmed: mods stay off for the session, as on the fablex path.
        sledgehammer_gate::ShStatus::SinglePlayerGateTripped => FablexStatus::Ok,
        _ => FablexStatus::ErrInternal,
    })
}

/// Shuts the staged boot down, if there is one. Its `shutdown` callback tears down
/// FableExt's runtime.
pub(crate) fn shutdown() {
    let boot = boot_slot().clone();
    if let Some(boot) = boot {
        boot.shutdown();
    }
}

fn boot_options(mods_dir: &Path) -> BootOptions {
    let boot_cfg = BootConfig::load(mods_dir);
    // Sledgehammer compares whole names, so a crash reporter that FableExt knows by part of its
    // name goes on the list under its full one.
    let exe_name = current_exe_file_name();
    let this_helper = is_helper_exe(&exe_name).then_some(exe_name);
    BootOptions {
        gate: gate_profile(mods_dir),
        exe_filter: ExeFilter {
            allowed: boot_cfg.allowed_exes.clone(),
            extra_denied: BUILTIN_DENIED_EXES
                .iter()
                .map(|s| (*s).to_owned())
                .chain(this_helper)
                .collect(),
        },
        stage1_fallback: (boot_cfg.stage1_fallback_seconds > 0)
            .then(|| Duration::from_secs(boot_cfg.stage1_fallback_seconds)),
        build_cache_dir: Some(mods_dir.join("_runtime").join("cache")),
        boot_path_env: Some(BOOT_PATH_ENV.to_owned()),
        exe_path: None,
        // The gate lists the game's folder. Recon mode must not count this as a call by the game.
        gate_probe: Some(Box::new(|exe, gate, online| {
            without_redirects(|| sledgehammer_gate::probe(exe, gate, online))
        })),
        io_callbacks: USE_SLEDGEHAMMER_IO_FRAME,
    }
}

/// FableExt's kill switches and gate policy, from `_config/fablex.toml` under `mods_dir`.
#[must_use]
pub fn gate_profile(mods_dir: &Path) -> GateProfile {
    let text = fablex_scene::safety_config::read_config_text(mods_dir);
    let config = SafetyConfig::from_toml_str(&text);
    let recon_enabled = toml::from_str::<toml::Value>(&text)
        .ok()
        .and_then(|v| v.get("fablex")?.get("recon")?.as_bool())
        .unwrap_or(false);
    GateProfile {
        kill_switch_env: Some(KILL_SWITCH_ENV.to_owned()),
        kill_switch_files: [KILL_SWITCH_FILE, KILL_SWITCH_TXT_FILE]
            .iter()
            .map(|name| mods_dir.join("_config").join(name))
            .collect(),
        kill_switch_config: config.kill_switch,
        policy: GatePolicy {
            recon_enabled,
            allow_store_build: config.allow_store_build,
            ..GatePolicy::default()
        },
    }
}

const fn mode(mode: ShMode) -> SafetyMode {
    match mode {
        ShMode::Armed => SafetyMode::Armed,
        ShMode::PassiveRecon => SafetyMode::PassiveRecon,
        ShMode::Disabled => SafetyMode::Disabled,
    }
}

/// The FableExt reason (FX code and player text) for one gate finding.
#[must_use]
pub fn fx_reason(reason: &GateReason, forces: ShMode) -> SafetyReason {
    let forces = mode(forces);
    let mut out = match reason {
        GateReason::KillSwitch(src) => safety_gate::kill_switch_reason(&match src {
            ShKillSwitch::Config => KillSwitchSource::Config,
            ShKillSwitch::File => KillSwitchSource::File,
            ShKillSwitch::Env => KillSwitchSource::Env,
        }),
        GateReason::AntiCheatModule { modules } => {
            safety_gate::anti_cheat_reason(&modules.join(", "))
        }
        GateReason::ModulesUnreadable => safety_gate::modules_unreadable_reason(),
        GateReason::AntiCheatFiles { files } => {
            safety_gate::anti_cheat_files_reason(&files.join(", "))
        }
        GateReason::StoreBuild { signals } => {
            let hits: Vec<String> = signals.iter().map(ToString::to_string).collect();
            safety_gate::store_build_reason(&hits.join("; "), forces)
        }
        GateReason::OnlineSession => {
            safety_gate::online_reason("the game reports an online session", forces)
        }
        GateReason::OnlineLaunchFlag { flags } => safety_gate::online_reason(
            &format!("the game was launched with {}", flags.join(" ")),
            forces,
        ),
    };
    out.forces = forces;
    out
}

/// A gate verdict in FableExt's terms, so logs, the self-test and Stage 1 read it as usual.
#[must_use]
pub fn fx_verdict(verdict: &Verdict) -> SafetyVerdict {
    SafetyVerdict {
        mode: mode(verdict.mode),
        reasons: verdict
            .findings
            .iter()
            .map(|f| fx_reason(&f.reason, f.forces))
            .collect(),
    }
}

fn boot_error_message(err: &BootError) -> String {
    match err {
        BootError::NotThisExe(r) => format!("FX-W001: not booting in this executable: {r}"),
        BootError::GateRefused(v) => {
            let fx = fx_verdict(v);
            let codes: Vec<&str> = fx.reasons.iter().map(|r| r.code.as_str()).collect();
            format!("{}: FableExt did not arm ({:?})", codes.join(","), fx.mode)
        }
        BootError::Framework(e) => e.clone(),
        BootError::Panicked => {
            "FX-E408: FableExt stopped after an internal error during boot".to_owned()
        }
        BootError::NotBooted => "Stage 1 requested before Stage 0".to_owned(),
        BootError::Stopped(stage) => {
            format!("FableExt is stopped until the game restarts ({stage:?})")
        }
    }
}

/// FableExt's side of the staged boot: each callback runs the same code as the `fablex`
/// path, under FableExt's runtime lock (always taken after the boot's own lock).
#[derive(Debug)]
struct FablexFramework {
    mods_dir: PathBuf,
}

impl FablexFramework {
    fn new(mods_dir: PathBuf) -> Self {
        Self { mods_dir }
    }

    fn log(&self, line: &str) {
        let slot = runtime::lock_runtime();
        match slot.as_ref() {
            Some(rt) => rt.log(line),
            None => {
                let _ = std::fs::create_dir_all(self.mods_dir.join("_runtime").join("logs"));
                runtime::emit_log_plain(&self.mods_dir, line);
            }
        }
    }
}

fn to_bridge_identity(id: &sledgehammer_rt::BuildIdentity) -> forzatech_bridge::BuildIdentity {
    forzatech_bridge::BuildIdentity {
        info: fablex_bridge_api::GameBuildInfo {
            steam_app_id: id.info.steam_app_id,
            steam_build_id: id.info.steam_build_id,
            exe_version: id.info.exe_version.clone(),
            exe_sha256: id.info.exe_sha256.clone(),
        },
        exe_path: id.exe_path.clone(),
        appmanifest: id.appmanifest.clone(),
        has_file_version: id.has_file_version,
        hash_from_cache: id.hash_from_cache,
    }
}

impl Framework for FablexFramework {
    fn stage0(&mut self, cx: &Stage0Context<'_>) -> Result<(), String> {
        let mut slot = runtime::lock_runtime();
        if slot.as_ref().is_some_and(runtime::StageRuntime::is_exited) {
            let _ = slot.take();
        }
        if slot.is_some() {
            return Err("FableExt's own runtime is already booted in this process".to_owned());
        }
        let exe_name = cx
            .exe_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        runtime::stage0_armed(
            &mut slot,
            ArmedStage0 {
                mods_dir: self.mods_dir.clone(),
                boot_cfg: BootConfig::load(&self.mods_dir),
                exe_name,
                safety: fx_verdict(cx.verdict),
                identity: Some(to_bridge_identity(cx.identity)),
            },
        )
    }

    fn stage1(&mut self, trigger: Stage1Trigger) {
        let mut slot = runtime::lock_runtime();
        if let Some(rt) = slot.as_mut() {
            runtime::boot_stage1_locked(rt, resolve_stage1_trigger_label(trigger));
        }
    }

    fn tick(&mut self, dt_seconds: f32) {
        // Called from the Present hook: never wait on the runtime lock (a co-save write may
        // hold it); skip the frame instead, as the fablex path does.
        let mut slot = match runtime::runtime_lock().try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        if let Some(rt) = slot.as_mut() {
            runtime::tick_locked(rt, dt_seconds);
        }
    }

    fn disarm(&mut self, verdict: &Verdict) {
        let fx = fx_verdict(verdict);
        let mut slot = runtime::lock_runtime();
        if let Some(rt) = slot.as_mut() {
            for line in runtime::safety_log_lines(&fx, "stage1") {
                rt.log(&line);
            }
            warn!("{}", fx.user_message());
            rt.disarm(fx);
        }
    }

    fn shutdown(&mut self) {
        if PROCESS_EXITING.load(Ordering::Acquire) {
            let _ = runtime::process_exit_locked();
        } else {
            let _ = runtime::shutdown_runtime_locked();
        }
    }

    fn event(&mut self, event: &BootEvent<'_>) {
        match event {
            BootEvent::NotThisExe(refusal) => info!("FableExt not booting: {refusal}"),
            BootEvent::GateRefused { verdict, .. } => {
                let fx = fx_verdict(verdict);
                for line in runtime::safety_log_lines(&fx, "stage0") {
                    self.log(&line);
                }
                warn!("{}", fx.user_message());
                if fx.mode == SafetyMode::PassiveRecon {
                    runtime::run_passive_recon(&self.mods_dir);
                }
            }
            BootEvent::Stage0Failed(e) => error!("FableExt Stage 0 failed: {e}"),
            BootEvent::Stage1Fallback { after } => self.log(
                &serde_json::json!({
                    "code": "FX-W003",
                    "level": "warn",
                    "component": "fablex-stage",
                    "message": "No DX12 Present seen; running Stage 1 without a frame hook. Scripts will not tick until a Present is seen.",
                    "after_seconds": after.as_secs(),
                })
                .to_string(),
            ),
            BootEvent::FrameworkPanicked { callback } => {
                error!("FableExt stopped: a panic in {callback}");
                self.log(
                    &serde_json::json!({
                        "code": "FX-E408",
                        "level": "error",
                        "component": "fablex-stage",
                        "message": "FableExt stopped after an internal error; mods are off until the game restarts",
                        "callback": callback,
                    })
                    .to_string(),
                );
            }
            // Gate warnings are logged with the runtime's first lines; Stage 1 logs FX-I003;
            // disarm logs its own reasons.
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sledgehammer_gate::{Finding, StoreSignal};

    #[test]
    fn every_gate_reason_maps_to_an_fx_code() {
        let cases = [
            (GateReason::KillSwitch(ShKillSwitch::File), "FX-E501"),
            (
                GateReason::AntiCheatModule {
                    modules: vec!["easyanticheat_x64.dll".into()],
                },
                "FX-E503",
            ),
            (GateReason::ModulesUnreadable, "FX-E503"),
            (
                GateReason::StoreBuild {
                    signals: vec![StoreSignal::PackagedProcess],
                },
                "FX-E502",
            ),
            (GateReason::OnlineSession, "FX-E504"),
            (
                GateReason::OnlineLaunchFlag {
                    flags: vec!["-online".into()],
                },
                "FX-E504",
            ),
            (
                GateReason::AntiCheatFiles {
                    files: vec!["EasyAntiCheat".into()],
                },
                "FX-W503",
            ),
        ];
        for (reason, code) in cases {
            let fx = fx_reason(&reason, ShMode::Disabled);
            assert_eq!(fx.code, code, "{reason}");
            assert!(!fx.what.is_empty() && !fx.fix.is_empty());
        }
    }

    #[test]
    fn verdict_keeps_mode_and_order() {
        let verdict = Verdict {
            mode: ShMode::PassiveRecon,
            findings: vec![
                Finding {
                    reason: GateReason::StoreBuild {
                        signals: vec![StoreSignal::MarkerFile("MicrosoftGame.config".into())],
                    },
                    forces: ShMode::PassiveRecon,
                },
                Finding {
                    reason: GateReason::AntiCheatFiles {
                        files: vec!["battleye".into()],
                    },
                    forces: ShMode::Armed,
                },
            ],
        };
        let fx = fx_verdict(&verdict);
        assert_eq!(fx.mode, SafetyMode::PassiveRecon);
        let codes: Vec<&str> = fx.reasons.iter().map(|r| r.code.as_str()).collect();
        assert_eq!(codes, ["FX-E502", "FX-W503"]);
        assert_eq!(fx.reasons[0].forces, SafetyMode::PassiveRecon);
        assert!(fx.reasons[0].why.contains("MicrosoftGame.config"));
        assert_eq!(fx.reasons[1].forces, SafetyMode::Armed);
    }

    #[test]
    fn gate_profile_reads_fablex_switches() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("_config")).unwrap();
        std::fs::write(
            dir.path().join("_config").join("fablex.toml"),
            "[safety]\nkill_switch = true\nallow_store_build = true\n[fablex]\nrecon = true\n",
        )
        .unwrap();
        let p = gate_profile(dir.path());
        assert_eq!(p.kill_switch_env.as_deref(), Some("FABLEX_DISABLE"));
        assert_eq!(
            p.kill_switch_files,
            ["DISABLE_FABLEX", "DISABLE_FABLEX.txt"]
                .map(|name| dir.path().join("_config").join(name))
        );
        assert!(p.kill_switch_config);
        assert!(p.policy.recon_enabled);
        assert!(p.policy.allow_store_build);
        assert_eq!(p.read_kill_switch(), Some(ShKillSwitch::Config));
    }

    #[test]
    fn game_update_trigger_override_maps_to_game_update_and_resets() {
        assert_eq!(
            resolve_stage1_trigger_label(Stage1Trigger::Present),
            "present"
        );
        assert_eq!(
            resolve_stage1_trigger_label(Stage1Trigger::Explicit),
            "explicit"
        );
        {
            let _guard = AtomicFlagGuard::enter(&STAGE1_GAME_UPDATE_TRIGGER);
            assert_eq!(
                resolve_stage1_trigger_label(Stage1Trigger::Explicit),
                "game_update"
            );
            // Consumed once; subsequent calls fall back to the raw trigger id.
            assert_eq!(
                resolve_stage1_trigger_label(Stage1Trigger::Explicit),
                "explicit"
            );
        }
        assert!(!STAGE1_GAME_UPDATE_TRIGGER.load(Ordering::Acquire));

        // Guard resets even if stage1 never consumed the flag (e.g., gate refused or panic).
        let _ = std::panic::catch_unwind(|| {
            let _guard = AtomicFlagGuard::enter(&STAGE1_GAME_UPDATE_TRIGGER);
            panic!("simulated stage1 failure");
        });
        assert!(!STAGE1_GAME_UPDATE_TRIGGER.load(Ordering::Acquire));
    }
}
