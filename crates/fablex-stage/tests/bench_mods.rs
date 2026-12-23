//! Tests the gameplay tests (`tests/bench-mods/`): the shipped test mods pass in a healthy
//! mock game, and every broken mock game listed for a check (`caught_by`) fails it.

mod mock_world;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fablex_addrlib::{
    check_call_args, Addressing, FunctionPrototype, HookArgValue, HookError, NestedCall, ParamType,
    ReturnType, ScriptHookInstall, ScriptedHookFn,
};
use fablex_bridge_api::{
    BridgeResult, BytePattern, CallbackFn, CallbackHandle, EngineBridge, FableRpgBridge,
    GameBuildInfo, GameplayBridge, GameplayOp, HookPoint, InMemoryGameplayBridge, MockEngineBridge,
    OverrideHandle, OverrideSource, TimeSkipReason, VPath,
};
use fablex_core::bench::{
    Answer, BenchRunner, BuildFacts, Catalogue, Options, Outcome, Tick, CHECK_FRAME_COST,
    FILES_MOD_ID, RESULT_TOPIC, RUNTIME_MOD, RUN_TOPIC,
};
use fablex_scene::{ModManifest, ResolvedMod};
use fablex_script::{ModVmStatus, ScriptHost, ScriptHostOptions};
use mock_world::{broken, World};

/// The function `bench_hooks` calls and hooks. It takes four integers and returns 1.
const RETURNS_ONE: &str = "selftest.returns_one";
/// Its address.
const ONE_ADDRESS: u64 = 0x1000;
const GOLD: &str = "fable:gold";

fn bench_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/bench-mods")
}

fn catalogue() -> Catalogue {
    Catalogue::parse(&fs::read_to_string(bench_dir().join("catalogue.toml")).unwrap()).unwrap()
}

/// How the mock game is broken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    /// Every second write is ignored, so checks pass sometimes.
    Flaky,
    HealthNotANumber,
    HealthZero,
    HealthAboveMax,
    WritesIgnored,
    OffByOne,
    AppliedTwice,
    WriteLostNextFrame,
    IdUnresolved,
    FileNotOpened,
    TickTooSlow,
    CallResultWrong,
    PrototypeWrong,
    HookNotCalled,
    UnhookIgnored,
    HookOrderReversed,
    OnlyFirstHookCalled,
    HookErrorLosesResult,
    HealthPassesMax,
    MultiplierWholeNumbers,
    OverspendAccepted,
    UnknownItemAccepted,
    StatNotANumber,
    StatsLinked,
    ClockRunsBackwards,
    ClockNotANumber,
    ModDataNotRolledBack,
    ModDataLostOnLoad,
    /// One of the broken versions of the made-up world.
    World(&'static str),
    /// Not a fault: nobody saves or loads.
    NobodySaves,
}

impl Fault {
    fn named(name: &str) -> Self {
        match name {
            "health_not_a_number" => Self::HealthNotANumber,
            "health_zero" => Self::HealthZero,
            "health_above_max" => Self::HealthAboveMax,
            "writes_ignored" => Self::WritesIgnored,
            "off_by_one" => Self::OffByOne,
            "applied_twice" => Self::AppliedTwice,
            "write_lost_next_frame" => Self::WriteLostNextFrame,
            "id_unresolved" => Self::IdUnresolved,
            "tick_too_slow" => Self::TickTooSlow,
            "file_not_opened" => Self::FileNotOpened,
            "call_result_wrong" => Self::CallResultWrong,
            "prototype_wrong" => Self::PrototypeWrong,
            "hook_not_called" => Self::HookNotCalled,
            "unhook_ignored" => Self::UnhookIgnored,
            "hook_order_reversed" => Self::HookOrderReversed,
            "only_first_hook_called" => Self::OnlyFirstHookCalled,
            "hook_error_loses_result" => Self::HookErrorLosesResult,
            "health_passes_max" => Self::HealthPassesMax,
            "multiplier_whole_numbers" => Self::MultiplierWholeNumbers,
            "overspend_accepted" => Self::OverspendAccepted,
            "unknown_item_accepted" => Self::UnknownItemAccepted,
            "stat_not_a_number" => Self::StatNotANumber,
            "stats_linked" => Self::StatsLinked,
            "clock_runs_backwards" => Self::ClockRunsBackwards,
            "clock_not_a_number" => Self::ClockNotANumber,
            "mod_data_not_rolled_back" => Self::ModDataNotRolledBack,
            "mod_data_lost_on_load" => Self::ModDataLostOnLoad,
            other => Self::World(
                broken::names()
                    .find(|n| *n == other)
                    .unwrap_or_else(|| panic!("the catalogue names no broken version '{other}'")),
            ),
        }
    }
}

/// Everything a check may change.
#[derive(Debug, Clone, PartialEq)]
struct Snapshot {
    health: f64,
    max_health: f64,
    damage: f64,
    god_mode: bool,
    items: Vec<(String, u32)>,
    stats: Vec<(String, f64)>,
}

/// The mock game's gameplay surface with one [`Fault`].
struct FaultyGameplay {
    state: InMemoryGameplayBridge,
    fault: Fault,
    mapped: bool,
    writes: Mutex<u32>,
    /// The values before this frame's writes.
    undo: Mutex<Option<Snapshot>>,
    /// Health while [`Fault::HealthPassesMax`] keeps it above max health.
    too_healthy: Mutex<Option<f64>>,
    /// Hours the loaded save is behind the mock's own clock.
    clock_back: Mutex<f64>,
}

impl FaultyGameplay {
    fn new(fault: Fault, mapped: bool) -> Self {
        let state = InMemoryGameplayBridge::new();
        state.add_item(GOLD, 25).unwrap();
        for (id, value) in state.known_stat_ids().iter().zip(3..) {
            state.set_stat(id, f64::from(value)).unwrap();
        }
        Self {
            state,
            fault,
            mapped,
            writes: Mutex::new(0),
            undo: Mutex::new(None),
            too_healthy: Mutex::new(None),
            clock_back: Mutex::new(0.0),
        }
    }

    fn values(&self) -> Snapshot {
        let s = &self.state;
        Snapshot {
            health: s.player_health().unwrap(),
            max_health: s.player_max_health().unwrap(),
            damage: s.damage_multiplier().unwrap(),
            god_mode: s.god_mode().unwrap(),
            items: s
                .known_item_ids()
                .into_iter()
                .map(|id| (id.clone(), s.item_count(&id).unwrap()))
                .collect(),
            stats: s
                .known_stat_ids()
                .into_iter()
                .map(|id| (id.clone(), s.stat(&id).unwrap()))
                .collect(),
        }
    }

    fn next_frame(&self) {
        self.state.advance_game_time(0.001).unwrap();
        if let Some(old) = self.undo.lock().unwrap().take() {
            self.restore(old);
        }
    }

    fn restore(&self, old: Snapshot) {
        let s = &self.state;
        s.set_player_max_health(old.max_health).unwrap();
        s.set_player_health(old.health).unwrap();
        s.set_damage_multiplier(old.damage).unwrap();
        s.set_god_mode(old.god_mode).unwrap();
        for (id, count) in old.items {
            let now = s.item_count(&id).unwrap();
            if now > count {
                s.remove_item(&id, now - count).unwrap();
            } else if now < count {
                s.add_item(&id, count - now).unwrap();
            }
        }
        for (id, value) in old.stats {
            s.set_stat(&id, value).unwrap();
        }
    }

    /// Whether this write reaches the game.
    fn accept_write(&self) -> bool {
        let mut writes = self.writes.lock().unwrap();
        *writes += 1;
        if self.fault == Fault::WriteLostNextFrame {
            self.undo.lock().unwrap().get_or_insert(self.values());
        }
        match self.fault {
            Fault::WritesIgnored => false,
            // Two writes per attempt: attempt 1 works, attempt 2 does not.
            Fault::Flaky => (*writes - 1) % 4 < 2,
            _ => true,
        }
    }

    fn amount(&self, count: u32) -> u32 {
        match self.fault {
            Fault::OffByOne => count + 1,
            Fault::AppliedTwice => count * 2,
            _ => count,
        }
    }

    /// What is stored when `value` is written.
    fn stored(&self, value: f64) -> f64 {
        value + f64::from(u8::from(self.fault == Fault::OffByOne))
    }
}

impl GameplayBridge for FaultyGameplay {
    fn supports(&self, _op: GameplayOp) -> bool {
        self.mapped
    }
    fn player_health(&self) -> BridgeResult<f64> {
        match self.fault {
            Fault::HealthNotANumber => Ok(f64::NAN),
            Fault::HealthZero => Ok(0.0),
            Fault::HealthAboveMax => Ok(self.state.player_max_health()? * 40.0),
            _ => match *self.too_healthy.lock().unwrap() {
                Some(health) => Ok(health),
                None => self.state.player_health(),
            },
        }
    }
    fn set_player_health(&self, health: f64) -> BridgeResult<f64> {
        if !self.accept_write() {
            return Ok(health);
        }
        if self.fault == Fault::HealthPassesMax {
            let above = health > self.state.player_max_health()?;
            *self.too_healthy.lock().unwrap() = above.then_some(health);
        }
        self.state.set_player_health(self.stored(health))
    }
    fn player_max_health(&self) -> BridgeResult<f64> {
        self.state.player_max_health()
    }
    fn set_player_max_health(&self, max_health: f64) -> BridgeResult<()> {
        if !self.accept_write() {
            return Ok(());
        }
        self.state.set_player_max_health(self.stored(max_health))
    }
    fn damage_multiplier(&self) -> BridgeResult<f64> {
        self.state.damage_multiplier()
    }
    fn set_damage_multiplier(&self, multiplier: f64) -> BridgeResult<()> {
        if !self.accept_write() {
            return Ok(());
        }
        let stored = if self.fault == Fault::MultiplierWholeNumbers {
            multiplier.trunc()
        } else {
            self.stored(multiplier)
        };
        self.state.set_damage_multiplier(stored)
    }
    fn god_mode(&self) -> BridgeResult<bool> {
        self.state.god_mode()
    }
    fn set_god_mode(&self, enabled: bool) -> BridgeResult<()> {
        if !self.accept_write() {
            return Ok(());
        }
        self.state.set_god_mode(enabled)
    }
    fn add_item(&self, item_id: &str, count: u32) -> BridgeResult<u32> {
        if !self.known_item_ids().iter().any(|id| id == item_id)
            && self.fault == Fault::UnknownItemAccepted
        {
            return Ok(count);
        }
        if !self.accept_write() {
            return Ok(self.state.item_count(item_id)? + count);
        }
        self.state.add_item(item_id, self.amount(count))
    }
    fn remove_item(&self, item_id: &str, count: u32) -> BridgeResult<u32> {
        if !self.accept_write() {
            return Ok(self.state.item_count(item_id)?.saturating_sub(count));
        }
        let removed = self.state.remove_item(item_id, count)?;
        // As if the hero now owed the rest.
        Ok(if self.fault == Fault::OverspendAccepted {
            count
        } else {
            removed
        })
    }
    fn item_count(&self, item_id: &str) -> BridgeResult<u32> {
        self.state.item_count(item_id)
    }
    fn known_item_ids(&self) -> Vec<String> {
        self.state.known_item_ids()
    }
    fn stat(&self, stat_id: &str) -> BridgeResult<f64> {
        if self.fault == Fault::StatNotANumber {
            return Ok(f64::NAN);
        }
        self.state.stat(stat_id)
    }
    fn set_stat(&self, stat_id: &str, value: f64) -> BridgeResult<()> {
        if !self.accept_write() {
            return Ok(());
        }
        if self.fault == Fault::StatsLinked {
            for id in self.known_stat_ids() {
                self.state.set_stat(&id, value)?;
            }
        }
        self.state.set_stat(stat_id, self.stored(value))
    }
    fn known_stat_ids(&self) -> Vec<String> {
        self.state.known_stat_ids()
    }
    fn game_time_hours(&self) -> BridgeResult<f64> {
        let hours = self.state.game_time_hours()? - *self.clock_back.lock().unwrap();
        Ok(match self.fault {
            Fault::ClockRunsBackwards => 1000.0 - hours,
            Fault::ClockNotANumber => f64::NAN,
            _ => hours,
        })
    }
}

struct Hook {
    handle: u64,
    mod_id: String,
    load_order: usize,
    run: ScriptedHookFn,
}

/// Added to the hook handles of the made-up world, to tell them from the others.
const WORLD_HANDLES: u64 = 1 << 32;

/// Address library with the function [`RETURNS_ONE`], the functions of the made-up [`World`],
/// and one [`Fault`].
struct FaultyFunctions {
    fault: Fault,
    mapped: bool,
    hooks: Mutex<Vec<Hook>>,
    installed: Mutex<u64>,
    world: World,
}

impl FaultyFunctions {
    fn new(fault: Fault, mapped: bool) -> Self {
        let world = match fault {
            Fault::World(name) => World::broken(name),
            Fault::HookOrderReversed => World::broken(broken::HOOKS_REVERSED),
            Fault::OnlyFirstHookCalled => World::broken(broken::ONE_HOOK_ONLY),
            _ => World::new(),
        };
        Self {
            fault,
            mapped,
            hooks: Mutex::default(),
            installed: Mutex::default(),
            world,
        }
    }

    fn has_hooks(&self) -> bool {
        !self.hooks.lock().unwrap().is_empty() || self.world.has_hooks()
    }

    /// The world, if this ID is one of its own.
    fn world_with(&self, id: &str) -> Option<&World> {
        (self.mapped && self.world.resolve_id(id).is_ok()).then_some(&self.world)
    }

    fn run(&self, hooks: &[ScriptedHookFn], args: &[HookArgValue]) -> HookArgValue {
        let Some((first, rest)) = hooks.split_first() else {
            return HookArgValue::Int(if self.fault == Fault::CallResultWrong {
                0
            } else {
                1
            });
        };
        let result = first(args, &|args| self.run(rest, args));
        // In these tests a hook that works never leaves the result at 1.
        if self.fault == Fault::HookErrorLosesResult && result == HookArgValue::Int(1) {
            return HookArgValue::Int(0);
        }
        result
    }
}

impl Addressing for FaultyFunctions {
    fn resolve_id(&self, id: &str) -> Result<u64, String> {
        if let Some(world) = self.world_with(id) {
            world.resolve_id(id)
        } else if self.mapped && id == RETURNS_ONE {
            Ok(ONE_ADDRESS)
        } else {
            Err(format!("'{id}' is not in the table"))
        }
    }
    fn prototype(&self, id: &str) -> Option<FunctionPrototype> {
        if let Some(world) = self.world_with(id) {
            return world.prototype(id);
        }
        let ty = if self.fault == Fault::PrototypeWrong {
            ParamType::F64
        } else {
            ParamType::Int
        };
        Some(FunctionPrototype::new(vec![ty; 4], ReturnType::Int))
    }
    fn build_info(&self) -> serde_json::Value {
        serde_json::json!({ "known_build": self.mapped })
    }
    fn call_function(
        &self,
        caller: &str,
        id: &str,
        args: &[HookArgValue],
    ) -> Result<HookArgValue, String> {
        if let Some(world) = self.world_with(id) {
            return world.call_function(caller, id, args);
        }
        check_call_args(id, &self.prototype(id).unwrap(), args)?;
        let _nested = NestedCall::enter(id)?;
        let mut hooks: Vec<ScriptedHookFn> = Vec::new();
        for hook in self.hooks.lock().unwrap().iter() {
            hooks.push(Arc::clone(&hook.run));
        }
        match self.fault {
            Fault::HookNotCalled => hooks.clear(),
            Fault::HookOrderReversed => hooks.reverse(),
            Fault::OnlyFirstHookCalled => hooks.truncate(1),
            _ => {}
        }
        Ok(self.run(&hooks, args))
    }
    fn hook_native(&self, _: &str, _: u64, _: usize) -> Result<(u64, usize), HookError> {
        unreachable!("test mods are Lua")
    }
    fn hook_scripted(
        &self,
        mod_id: &str,
        target: u64,
        load_order: usize,
        proto: FunctionPrototype,
        run: ScriptedHookFn,
    ) -> Result<ScriptHookInstall, HookError> {
        if target != ONE_ADDRESS {
            let mut install = self
                .world
                .hook_scripted(mod_id, target, load_order, proto, run)?;
            install.handle += WORLD_HANDLES;
            return Ok(install);
        }
        let mut installed = self.installed.lock().unwrap();
        *installed += 1;
        let handle = *installed;
        let mut hooks = self.hooks.lock().unwrap();
        hooks.push(Hook {
            handle,
            mod_id: mod_id.to_owned(),
            load_order,
            run,
        });
        hooks.sort_by_key(|h| (h.load_order, h.handle));
        Ok(ScriptHookInstall {
            handle,
            existing_owners: Vec::new(),
        })
    }
    fn unhook(&self, mod_id: &str, handle: u64) -> Result<(), HookError> {
        if let Some(handle) = handle.checked_sub(WORLD_HANDLES) {
            return self.world.unhook(mod_id, handle);
        }
        if self.fault != Fault::UnhookIgnored {
            self.hooks
                .lock()
                .unwrap()
                .retain(|h| h.handle != handle || h.mod_id != mod_id);
        }
        Ok(())
    }
    fn unhook_all(&self, mod_id: &str, side: fablex_bridge_api::ModSide) {
        self.world.unhook_all(mod_id, side);
        self.hooks.lock().unwrap().retain(|h| h.mod_id != mod_id);
    }
}

struct FaultyGame {
    inner: MockEngineBridge,
    gameplay: FaultyGameplay,
}

impl EngineBridge for FaultyGame {
    fn build_info(&self) -> GameBuildInfo {
        self.inner.build_info()
    }
    fn mount_virtual_override(
        &self,
        vpath: &VPath,
        source: OverrideSource,
    ) -> BridgeResult<OverrideHandle> {
        self.inner.mount_virtual_override(vpath, source)
    }
    fn unmount_virtual_override(&self, handle: OverrideHandle) -> BridgeResult<()> {
        self.inner.unmount_virtual_override(handle)
    }
    fn resolve_signature(&self, pattern: &BytePattern) -> BridgeResult<usize> {
        self.inner.resolve_signature(pattern)
    }
    fn register_callback(
        &self,
        hook_point: HookPoint,
        priority: i32,
        cb: CallbackFn,
    ) -> BridgeResult<CallbackHandle> {
        self.inner.register_callback(hook_point, priority, cb)
    }
    fn unregister_callback(&self, handle: CallbackHandle) -> BridgeResult<()> {
        self.inner.unregister_callback(handle)
    }
    fn query_rpg_domain(&self) -> Option<&dyn FableRpgBridge> {
        self.inner.query_rpg_domain()
    }
    fn query_gameplay(&self) -> Option<&dyn GameplayBridge> {
        Some(&self.gameplay)
    }
}

fn test_mods() -> Vec<ResolvedMod> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(bench_dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.join("manifest.json").is_file())
        .collect();
    dirs.sort();
    dirs.into_iter()
        .zip(1..)
        .map(|(dir, priority)| {
            let manifest = ModManifest::from_file(&dir.join("manifest.json"), None)
                .unwrap_or_else(|d| panic!("{}: {}", dir.display(), d.why));
            ResolvedMod {
                mod_id: manifest.mod_id.clone(),
                priority,
                manifest,
                mod_dir: Some(dir),
                real_path: None,
                source_mod_name: None,
            }
        })
        .collect()
}

struct Run {
    runner: BenchRunner,
    before: Snapshot,
    after: Snapshot,
    /// The made-up world before and after.
    world: [String; 2],
    /// Functions of the made-up world each check used.
    used: BTreeMap<String, BTreeSet<&'static str>>,
}

impl Run {
    fn outcomes(&self) -> BTreeMap<String, Outcome> {
        catalogue()
            .checks
            .iter()
            .filter_map(|c| Some((c.id.clone(), self.runner.result(&c.id)?.0)))
            .collect()
    }
}

fn mapped_build(fault: Fault) -> BuildFacts {
    BuildFacts {
        exe: "MockGame.exe".to_owned(),
        exe_sha256: "ab".repeat(32),
        table_game: Some("fable".to_owned()),
        table_digest: Some(format!("sha256:{}", "cd".repeat(32))),
        known_build: true,
        ids_total: 4,
        ids_resolved: if fault == Fault::IdUnresolved { 3 } else { 4 },
        ..BuildFacts::default()
    }
}

/// Runs the whole list in a mock game with `fault`.
fn run(fault: Fault, mapped: bool, options: Options) -> Run {
    run_in(fault, mapped, true, options)
}

/// Someone who saves twice with different gold and loads the saves in turn, one of them
/// twice, while `bench_saves` watches.
#[derive(Default)]
struct Player {
    since: Option<u64>,
    saves: Vec<(Snapshot, f64, fablex_sdk::CoSaveStore)>,
}

impl Player {
    fn act(&mut self, frame: u64, game: &FaultyGameplay, host: &ScriptHost) {
        let Some(since) = self.since else { return };
        match frame - since {
            10 => self.save(game, host),
            20 => {
                game.state.add_item(GOLD, 7).unwrap();
                game.state
                    .skip_game_time(5.0, TimeSkipReason::Sleep)
                    .unwrap();
                self.save(game, host);
            }
            30 => self.load(0, game, host),
            40 | 50 => self.load(1, game, host),
            60 => self.load(0, game, host),
            _ => {}
        }
    }

    fn save(&mut self, game: &FaultyGameplay, host: &ScriptHost) {
        assert!(host.dispatch_lifecycle_global("on_save", None).is_empty());
        self.saves.push((
            game.values(),
            game.state.game_time_hours().unwrap(),
            host.cosave().lock().unwrap().clone(),
        ));
    }

    fn load(&self, slot: usize, game: &FaultyGameplay, host: &ScriptHost) {
        let (values, hours, data) = &self.saves[slot];
        game.restore(values.clone());
        // The mock clock only goes forward, so remember how far back the save is.
        let ahead = game.state.game_time_hours().unwrap() - hours;
        *game.clock_back.lock().unwrap() = ahead;
        match game.fault {
            Fault::ModDataNotRolledBack => {}
            Fault::ModDataLostOnLoad => *host.cosave().lock().unwrap() = Default::default(),
            _ => *host.cosave().lock().unwrap() = data.clone(),
        }
        assert!(host.dispatch_lifecycle_global("on_load", None).is_empty());
    }
}

/// Same, with or without a loaded save.
fn run_in(fault: Fault, mapped: bool, world: bool, options: Options) -> Run {
    let game = Arc::new(FaultyGame {
        inner: MockEngineBridge::new(),
        gameplay: FaultyGameplay::new(fault, mapped),
    });
    let host = ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::clone(&game) as Arc<dyn EngineBridge>,
        multiplexer: Arc::new(fablex_scene::CallbackMultiplexer::new()),
        cosave: Arc::new(Mutex::new(fablex_sdk::CoSaveStore::new())),
        config_override_dir: None,
    });
    let functions = Arc::new(FaultyFunctions::new(fault, mapped));
    let world_before = functions.world.describe();
    host.set_addressing(Some(Arc::clone(&functions) as Arc<dyn Addressing>));
    host.load_resolved_mods(&test_mods(), None);
    let inbox = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&inbox);
    host.event_bus()
        .subscribe(
            "test_runner",
            RESULT_TOPIC,
            Arc::new(move |_topic, payload| {
                sink.lock().unwrap().push(Answer::from_payload(payload));
            }),
        )
        .unwrap();

    let facts = if mapped {
        mapped_build(fault)
    } else {
        BuildFacts::default()
    };
    let before = game.gameplay.values();
    let mut runner = BenchRunner::new(catalogue(), options, facts);
    let mut player = Player::default();
    let mut used: BTreeMap<String, BTreeSet<&'static str>> = BTreeMap::new();
    for frame in 1..60_000 {
        game.gameplay.next_frame();
        functions.world.next_frame();
        player.act(frame, &game.gameplay, &host);
        host.run_frame(1.0 / 60.0);
        for answer in std::mem::take(&mut *inbox.lock().unwrap()) {
            let ids = functions.world.take_used();
            used.entry(answer.id.clone()).or_default().extend(ids);
            runner.on_answer(&answer, frame);
        }
        let request = runner.step(
            &Tick {
                frame,
                presented: frame,
                tick_cost: Duration::from_millis(if fault == Fault::TickTooSlow { 3 } else { 1 }),
                lua_cost: Duration::from_micros(400),
                world_ready: world && frame > 10,
                files_served: mapped.then_some((usize::from(fault != Fault::FileNotOpened), 1)),
                supports: &|op| game.gameplay.supports(op),
                id_resolved: &|id| functions.resolve_id(id).is_ok(),
                knows_item: &|item| game.gameplay.known_item_ids().iter().any(|i| i == item),
                mod_active: &|id| host.mod_status(id) == Some(ModVmStatus::Active),
            },
            Duration::from_millis(frame * 16),
        );
        if let Some(request) = request {
            if request.id == "saves.data_follows_save" && fault != Fault::NobodySaves {
                player.since = Some(frame);
            }
            host.event_bus()
                .emit(RUN_TOPIC, &request.payload())
                .unwrap();
        }
        if runner.is_done() {
            assert!(
                fault == Fault::UnhookIgnored || !functions.has_hooks(),
                "a hook was left installed with {fault:?}"
            );
            return Run {
                runner,
                before,
                after: game.gameplay.values(),
                world: [world_before, functions.world.describe()],
                used,
            };
        }
    }
    panic!("the run with {fault:?} never finished");
}

fn throwaway() -> Options {
    Options {
        throwaway_save: true,
        ..Options::default()
    }
}

#[test]
fn healthy_game_passes_and_is_left_as_it_was() {
    let run = run(Fault::None, true, throwaway());
    let mut failed = Vec::new();
    for check in catalogue().checks.iter().filter(|c| c.automatic) {
        let (outcome, detail) = run.runner.result(&check.id).unwrap();
        if outcome != Outcome::Pass {
            failed.push(format!("{}: {outcome:?}, {detail}", check.id));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(run.before, run.after);
    assert_eq!(run.world[0], run.world[1]);
}

#[test]
fn every_check_fails_on_the_broken_games_it_lists() {
    let mut wanted: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for check in catalogue().checks {
        for fault in check.caught_by {
            wanted.entry(fault).or_default().push(check.id.clone());
        }
    }
    let mut missed = Vec::new();
    for (name, checks) in wanted {
        let options = Options {
            only: checks.clone(),
            ..throwaway()
        };
        let run = run(Fault::named(&name), true, options);
        for id in checks {
            let (outcome, detail) = run.runner.result(&id).unwrap();
            // A script error would fail it whatever the fault, and so prove nothing.
            if outcome != Outcome::Fail || detail.starts_with("error:") {
                missed.push(format!("{id} with '{name}': {outcome:?}, {detail}"));
            }
        }
    }
    assert!(missed.is_empty(), "{missed:#?}");
}

#[test]
fn mixed_results_are_unstable_not_a_pass() {
    let run = run(Fault::Flaky, true, throwaway());
    let outcomes = run.outcomes();
    assert_eq!(outcomes["health.round_trip"], Outcome::Unstable);
    let canary = run.runner.canary_report();
    assert_eq!(canary["passed"], false);
}

#[test]
fn unmapped_game_reports_not_mapped_without_errors() {
    let run = run(Fault::None, false, throwaway());
    for (id, outcome) in run.outcomes() {
        // FableExt's own cost needs nothing from the game.
        let expected = if id == CHECK_FRAME_COST {
            Outcome::Pass
        } else {
            Outcome::NotMapped
        };
        assert_eq!(outcome, expected, "{id}");
    }
    assert_eq!(run.runner.canary_report()["passed"], false);
}

#[test]
fn checks_that_need_no_save_run_at_the_main_menu() {
    let options = Options {
        world_ready_seconds: 60,
        ..throwaway()
    };
    let run = run_in(Fault::None, true, false, options);
    for check in catalogue()
        .checks
        .iter()
        .filter(|c| c.automatic && c.mod_id != RUNTIME_MOD)
    {
        let wanted = if check.needs_world {
            Outcome::Skip
        } else {
            Outcome::Pass
        };
        assert_eq!(run.outcomes()[&check.id], wanted, "{}", check.id);
    }
}

#[test]
fn watching_for_saves_that_never_come_is_no_pass() {
    // The healthy run saves and loads. Without that, there is nothing to judge.
    let run = run(Fault::NobodySaves, true, throwaway());
    assert_eq!(run.outcomes()["saves.data_follows_save"], Outcome::Skip);
}

#[test]
fn checks_that_change_the_save_need_a_throwaway_save() {
    let run = run(Fault::None, true, Options::default());
    for check in catalogue().checks.iter().filter(|c| c.changes_save) {
        assert_eq!(run.outcomes()[&check.id], Outcome::Skip, "{}", check.id);
    }
    assert_eq!(run.before, run.after);
    assert_eq!(run.world[0], run.world[1]);
}

#[test]
fn every_check_belongs_to_a_test_mod_and_every_mod_to_a_check() {
    let mods = test_mods();
    let list = catalogue();
    for check in list.checks.iter().filter(|c| c.mod_id != RUNTIME_MOD) {
        assert!(
            mods.iter().any(|m| m.mod_id == check.mod_id),
            "{} names no test mod",
            check.id
        );
    }
    let helpers: Vec<&String> = list.checks.iter().flat_map(|c| &c.with_mods).collect();
    for helper in &helpers {
        assert!(mods.iter().any(|m| m.mod_id == **helper), "no {helper}");
    }
    let helper = fs::read_to_string(bench_dir().join("bench_vitals/scripts/bench.lua")).unwrap();
    let world_helper =
        fs::read_to_string(bench_dir().join("bench_strength/scripts/world.lua")).unwrap();
    // The orchestrator fills `bench_files`; the runtime checks it.
    let judges = mods
        .iter()
        .filter(|m| m.mod_id != FILES_MOD_ID && !helpers.contains(&&m.mod_id));
    for m in judges {
        assert!(
            list.checks.iter().any(|c| c.mod_id == m.mod_id),
            "{} has no check",
            m.mod_id
        );
        let copy = m.mod_dir.as_ref().unwrap().join("scripts/bench.lua");
        assert_eq!(
            fs::read_to_string(copy).unwrap(),
            helper,
            "{}: scripts/bench.lua differs from the other copies",
            m.mod_id
        );
        let copy = m.mod_dir.as_ref().unwrap().join("scripts/world.lua");
        if copy.is_file() {
            assert_eq!(
                fs::read_to_string(copy).unwrap(),
                world_helper,
                "{}: scripts/world.lua differs from the other copies",
                m.mod_id
            );
        }
    }
}

/// `needs_ids` is the list of functions to look for in a new game, so it must be complete
/// and name nothing that is not needed.
#[test]
fn checks_list_exactly_the_world_functions_they_use() {
    let run = run(Fault::None, true, throwaway());
    let list = catalogue();
    let mut wrong = BTreeMap::new();
    for check in list.checks.iter().filter(|c| c.automatic) {
        let used = run.used.get(&check.id).cloned().unwrap_or_default();
        let listed: BTreeSet<&str> = check
            .needs_ids
            .iter()
            .map(String::as_str)
            .filter(|id| id.starts_with("bench."))
            .collect();
        if used != listed {
            wrong.insert(&check.id, used);
        }
    }
    let used = serde_json::to_string(&wrong).unwrap();
    assert!(wrong.is_empty(), "these checks use other functions: {used}");
}

#[test]
fn every_broken_world_is_caught_by_a_check() {
    let caught: BTreeSet<String> = catalogue()
        .checks
        .into_iter()
        .flat_map(|c| c.caught_by)
        .collect();
    let missed: Vec<_> = broken::names().filter(|n| !caught.contains(*n)).collect();
    assert!(missed.is_empty(), "no check names {missed:?}");
}
