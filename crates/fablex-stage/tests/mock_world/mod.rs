//! A small made-up game world for the gameplay test mods: towns, people, combat, magic,
//! crime, family, property, shops, jobs and a quest, with time, travel and saves.
//!
//! It stands in for systems FableExt has no function for yet. A test mod reaches it the way
//! it would reach the real game, through the address library: `fablex.addr.call` runs a
//! function and `fablex.addr.hook` watches one. The world's own code calls its `on_…`
//! functions through the same hooks, so a hook sees what the game does by itself too.
//!
//! Every name, number and rule here is made up. The IDs start with `bench.` and say nothing
//! about what the real game calls a function, or whether it has one. This is test code: it is
//! never part of a DLL that ships.
//!
//! All arguments and results are whole numbers. People, homes, shops and so on are numbered,
//! `0` means nobody or nothing, and an action returns `0` when the world refuses it. Nothing
//! is random, so the same calls always give the same world.

pub mod broken;
mod combat;
mod hero;
mod town;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use fablex_addrlib::{
    check_call_args, Addressing, FunctionPrototype, HookArgValue, HookError, NestedCall, ParamType,
    ReturnType, ScriptHookInstall, ScriptedHookFn,
};

/// The hero's number, before and after growing up.
pub const HERO: i64 = 1;
/// Longest time one `bench.clock.advance` call may skip.
const MAX_SKIP_HOURS: i64 = 24 * 60;
/// Handle = generation * this + number, so old handles stop working after a load or journey.
const HANDLE_STEP: i64 = 1_000_000;

/// One function of the world. It may call other functions with [`World::call`], but never
/// while it holds [`World::state`]: a hook may call back into the world.
type Body = fn(&World, &[i64]) -> i64;

pub struct Function {
    pub id: &'static str,
    args: usize,
    run: Body,
}

const fn function(id: &'static str, args: usize, run: Body) -> Function {
    Function { id, args, run }
}

/// Everything a save holds.
#[derive(Debug, Clone, PartialEq, Eq)]
struct State {
    hours: i64,
    region_open: bool,
    /// Where the hero is.
    town: i64,
    actors: BTreeMap<i64, combat::Actor>,
    next_actor: i64,
    hero: hero::Hero,
    towns: BTreeMap<i64, town::Town>,
    homes: BTreeMap<i64, town::Home>,
    businesses: BTreeMap<i64, town::Business>,
    shops: BTreeMap<i64, town::Shop>,
}

struct Hook {
    handle: u64,
    mod_id: String,
    load_order: usize,
    run: ScriptedHookFn,
}

pub struct World {
    state: Mutex<State>,
    saves: Mutex<BTreeMap<i64, State>>,
    generation: AtomicI64,
    /// Hooks by function index, outermost first.
    hooks: Mutex<BTreeMap<usize, Vec<Hook>>>,
    installed: AtomicU64,
    /// Name of the [`broken`] version this is.
    broken: Option<&'static str>,
    /// Functions a mod called or hooked.
    used: Mutex<BTreeSet<&'static str>>,
}

const CORE: &[Function] = &[
    function("bench.clock.hours", 0, |w, _| w.state().hours),
    function("bench.clock.advance", 1, |w, a| w.advance(a[0])),
    function("bench.clock.on_day", 1, |w, a| town::new_day(w, a[0])),
    function("bench.save.save", 1, |w, a| {
        let state = w.state().clone();
        w.saves.lock().unwrap().insert(a[0], state);
        1
    }),
    function("bench.save.load", 1, |w, a| w.load(a[0])),
    function("bench.area.town", 0, |w, _| w.state().town),
    function("bench.area.travel", 1, |w, a| {
        let known = w.state().towns.contains_key(&a[0]);
        if known {
            w.state().town = a[0];
            w.generation.fetch_add(1, Ordering::Relaxed);
        }
        i64::from(known)
    }),
    // An expansion: one more town, with people and an item no save has seen before.
    function("bench.area.open_region", 0, |w, _| {
        let mut state = w.state();
        if state.region_open {
            return 0;
        }
        state.region_open = true;
        town::add_town(&mut state, 3);
        1
    }),
];

fn functions() -> impl Iterator<Item = &'static Function> {
    CORE.iter()
        .chain(combat::FUNCTIONS)
        .chain(hero::FUNCTIONS)
        .chain(town::FUNCTIONS)
}

/// The IDs of all functions of the world.
#[allow(dead_code)] // each test program uses its own part of the world
pub fn ids() -> Vec<&'static str> {
    functions().map(|f| f.id).collect()
}

fn find(id: &str) -> Option<(usize, &'static Function)> {
    functions().enumerate().find(|(_, f)| f.id == id)
}

impl World {
    pub fn new() -> Self {
        let mut state = State {
            hours: 8,
            region_open: false,
            town: 1,
            actors: BTreeMap::from([(HERO, combat::Actor::new(combat::Kind::Hero, 100))]),
            next_actor: HERO + 1,
            hero: hero::Hero::default(),
            towns: BTreeMap::new(),
            homes: BTreeMap::new(),
            businesses: BTreeMap::new(),
            shops: BTreeMap::new(),
        };
        town::add_town(&mut state, 1);
        town::add_town(&mut state, 2);
        Self {
            state: Mutex::new(state),
            saves: Mutex::default(),
            generation: AtomicI64::new(1),
            hooks: Mutex::default(),
            installed: AtomicU64::new(0),
            broken: None,
            used: Mutex::default(),
        }
    }

    /// The [`broken`] version of this name.
    pub fn broken(name: &'static str) -> Self {
        assert!(
            broken::names().any(|n| n == name),
            "no broken world '{name}'"
        );
        Self {
            broken: Some(name),
            ..Self::new()
        }
    }

    /// Everything a save would hold, to compare.
    pub fn describe(&self) -> String {
        format!("{:?}", self.state())
    }

    /// Takes the IDs mods have called or hooked since the last call.
    pub fn take_used(&self) -> BTreeSet<&'static str> {
        std::mem::take(&mut self.used.lock().unwrap())
    }

    pub fn has_hooks(&self) -> bool {
        self.hooks.lock().unwrap().values().any(|h| !h.is_empty())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Runs a function with every hook on it, as game code would.
    pub fn call(&self, id: &str, args: &[i64]) -> i64 {
        let (index, function) = find(id).unwrap_or_else(|| panic!("no function '{id}'"));
        assert_eq!(args.len(), function.args, "'{id}' got the wrong arguments");
        self.run(index, function, args)
    }

    fn run(&self, index: usize, function: &'static Function, args: &[i64]) -> i64 {
        match self.broken.and_then(|name| broken::find(name, function.id)) {
            Some(instead) => {
                let normal = broken::Normal {
                    world: self,
                    index,
                    function,
                    args,
                };
                instead(self, args, &normal)
            }
            None => self.run_unbroken(index, function, args),
        }
    }

    fn run_unbroken(&self, index: usize, function: &Function, args: &[i64]) -> i64 {
        // Copied, because a hook may add or remove hooks.
        let mut hooks: Vec<ScriptedHookFn> = self
            .hooks
            .lock()
            .unwrap()
            .get(&index)
            .into_iter()
            .flatten()
            .map(|h| Arc::clone(&h.run))
            .collect();
        match self.broken {
            Some(broken::HOOKS_REVERSED) => hooks.reverse(),
            Some(broken::ONE_HOOK_ONLY) => hooks.truncate(1),
            _ => {}
        }
        let args: Vec<HookArgValue> = args.iter().map(|n| HookArgValue::Int(*n)).collect();
        whole(self.chain(&hooks, function, &args))
    }

    fn chain(
        &self,
        hooks: &[ScriptedHookFn],
        function: &Function,
        args: &[HookArgValue],
    ) -> HookArgValue {
        match hooks.split_first() {
            Some((first, rest)) => first(args, &|args| self.chain(rest, function, args)),
            None => {
                let args: Vec<i64> = args.iter().map(|a| whole(*a)).collect();
                HookArgValue::Int((function.run)(self, &args))
            }
        }
    }

    /// One frame: spells cool down and wear off.
    pub fn next_frame(&self) {
        combat::next_frame(self);
    }

    fn advance(&self, hours: i64) -> i64 {
        if !(1..=MAX_SKIP_HOURS).contains(&hours) {
            return 0;
        }
        for _ in 0..hours {
            let now = {
                let mut state = self.state();
                state.hours += 1;
                town::follow_routines(&mut state);
                state.hours
            };
            if now % 24 == 0 {
                self.call("bench.clock.on_day", &[now / 24]);
            }
        }
        1
    }

    fn load(&self, slot: i64) -> i64 {
        let Some(mut saved) = self.saves.lock().unwrap().get(&slot).cloned() else {
            return 0;
        };
        // A mod's control over the companion is not part of a save.
        saved.hero.lease = false;
        *self.state() = saved;
        self.generation.fetch_add(1, Ordering::Relaxed);
        1
    }

    fn handle(&self, actor: i64) -> i64 {
        self.generation.load(Ordering::Relaxed) * HANDLE_STEP + actor
    }

    /// The actor behind a handle, if the handle is not from before a load or journey.
    fn actor_of(&self, handle: i64) -> i64 {
        let current = handle.div_euclid(HANDLE_STEP) == self.generation.load(Ordering::Relaxed);
        if current {
            handle.rem_euclid(HANDLE_STEP)
        } else {
            0
        }
    }

    /// The hero grew up: the old body is gone, and so are handles to it.
    fn replace_loaded_actors(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
    }
}

/// A hook may return any number type.
fn whole(value: HookArgValue) -> i64 {
    match value {
        HookArgValue::Int(n) => n,
        HookArgValue::F32(n) => n as i64,
        HookArgValue::F64(n) => n as i64,
        HookArgValue::Bool(b) => i64::from(b),
        HookArgValue::Void | HookArgValue::Ptr(_) => 0,
    }
}

/// Address of the first function; each takes 16 bytes.
const BASE: u64 = 0x10_0000;

impl Addressing for World {
    fn resolve_id(&self, id: &str) -> Result<u64, String> {
        find(id)
            .map(|(index, _)| BASE + index as u64 * 16)
            .ok_or_else(|| format!("'{id}' is not in the table"))
    }
    fn build_info(&self) -> serde_json::Value {
        serde_json::json!({ "known_build": true })
    }
    fn prototype(&self, id: &str) -> Option<FunctionPrototype> {
        let (_, function) = find(id)?;
        let args = vec![ParamType::Int; function.args];
        Some(FunctionPrototype::new(args, ReturnType::Int))
    }
    fn call_function(
        &self,
        _caller: &str,
        id: &str,
        args: &[HookArgValue],
    ) -> Result<HookArgValue, String> {
        let (index, function) = find(id).ok_or_else(|| format!("'{id}' is not in the table"))?;
        check_call_args(id, &self.prototype(id).unwrap(), args)?;
        let _nested = NestedCall::enter(id)?;
        self.used.lock().unwrap().insert(function.id);
        let args: Vec<i64> = args.iter().map(|a| whole(*a)).collect();
        Ok(HookArgValue::Int(self.run(index, function, &args)))
    }
    fn hook_native(&self, _: &str, _: u64, _: usize) -> Result<(u64, usize), HookError> {
        unreachable!("test mods are Lua")
    }
    fn hook_scripted(
        &self,
        mod_id: &str,
        target: u64,
        load_order: usize,
        _proto: FunctionPrototype,
        run: ScriptedHookFn,
    ) -> Result<ScriptHookInstall, HookError> {
        let handle = self.installed.fetch_add(1, Ordering::Relaxed) + 1;
        let index = usize::try_from((target - BASE) / 16).unwrap();
        self.used
            .lock()
            .unwrap()
            .extend(functions().nth(index).map(|f| f.id));
        let mut hooks = self.hooks.lock().unwrap();
        let list = hooks.entry(index).or_default();
        let mut existing_owners: Vec<String> = list.iter().map(|h| h.mod_id.clone()).collect();
        existing_owners.retain(|owner| owner != mod_id);
        existing_owners.dedup();
        list.push(Hook {
            handle,
            mod_id: mod_id.to_owned(),
            load_order,
            run,
        });
        list.sort_by_key(|h| (h.load_order, h.handle));
        Ok(ScriptHookInstall {
            handle,
            existing_owners,
        })
    }
    fn unhook(&self, mod_id: &str, handle: u64) -> Result<(), HookError> {
        if self.broken == Some(broken::UNHOOK_REMOVES_ALL) {
            self.hooks.lock().unwrap().clear();
            return Ok(());
        }
        for list in self.hooks.lock().unwrap().values_mut() {
            let before = list.len();
            list.retain(|h| h.handle != handle || h.mod_id != mod_id);
            if list.len() < before {
                return Ok(());
            }
        }
        Err(HookError::UnknownHandle(handle))
    }
    fn unhook_all(&self, mod_id: &str, _side: fablex_bridge_api::ModSide) {
        for list in self.hooks.lock().unwrap().values_mut() {
            list.retain(|h| h.mod_id != mod_id);
        }
    }
}
