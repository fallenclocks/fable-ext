//! `[database] live_patches`: mods change values in a SQLite database the game has open.
//!
//! A patch with a `.slt` target normally does nothing while the game runs, because FableExt does
//! not rewrite databases. With this setting on, FableExt finds the SQLite library inside the
//! game by itself, hooks four of its functions, and shows the game changed copies of the tables
//! that mods patch (see [`Layer`]). No address library entry is needed. The setting is off by
//! default, and nothing is searched or hooked without a patch that needs it.

#![allow(unsafe_code)]

mod api;
mod layer;
mod listing;
mod plan;
#[cfg(test)]
mod tests;

use core::ffi::{c_char, c_int, c_void};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use fablex_addrlib::PeImage;
use fablex_bridge_api::VPath;
use fablex_scene::PatchPlan;

pub use api::{Db, ExecCallback, SqliteApi, Stmt};
pub use layer::{Forgotten, Layer, MAX_BYTES, MAX_ROWS};
pub use listing::{Database, ListedColumn, ListedTable};
pub use plan::Event;

use crate::addressing::HookBackend;

/// A game and the libraries it ships can each bring their own SQLite. More than this many are
/// not expected, and the rest is left alone.
const MAX_LIBRARIES: usize = 4;

struct Installed {
    layer: Layer,
    targets: [usize; 4],
}

/// One slot per SQLite library. The hooks stay in place, switched on or off, until the game
/// closes, because a game thread can be inside one at any time.
static INSTALLED: [OnceLock<Installed>; MAX_LIBRARIES] = [const { OnceLock::new() }; MAX_LIBRARIES];
/// Keeps two starts from installing at once.
static STARTING: Mutex<()> = Mutex::new(());
/// Goes up with every start and stop, so an old search knows that it is no longer wanted.
static RUN: AtomicU64 = AtomicU64::new(0);
/// What a later search found, for [`take_events`].
static LATE_EVENTS: Mutex<Vec<Event>> = Mutex::new(Vec::new());

/// Pauses before looking for SQLite again. A protected game can unpack its code, and any game
/// can load a library, some time after FableExt starts.
const LOOK_AGAIN: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(45),
];

/// The names of the game's tables go here, under `FableExtMods/`.
pub const TABLES_FILE: &str = "_runtime/database/tables.json";

fn installed() -> impl Iterator<Item = &'static Installed> {
    INSTALLED.iter().filter_map(OnceLock::get)
}

/// The layer whose hook runs. It is set before the hook is switched on.
fn layer_of<const N: usize>() -> Option<&'static Layer> {
    INSTALLED[N].get().map(|i| &i.layer)
}

const SQLITE_MISUSE: c_int = 21;

unsafe extern "C" fn step_hook<const N: usize>(stmt: Stmt) -> c_int {
    // SAFETY: Called by the game in place of `sqlite3_step`, with its argument.
    layer_of::<N>().map_or(SQLITE_MISUSE, |l| unsafe { l.step(stmt) })
}

unsafe extern "C" fn exec_hook<const N: usize>(
    db: Db,
    sql: *const c_char,
    callback: ExecCallback,
    argument: *mut c_void,
    message: *mut *mut c_char,
) -> c_int {
    // SAFETY: Called by the game in place of `sqlite3_exec`, with its arguments.
    layer_of::<N>().map_or(SQLITE_MISUSE, |l| unsafe {
        l.exec(db, sql, callback, argument, message)
    })
}

unsafe extern "C" fn close_hook<const N: usize>(db: Db) -> c_int {
    // SAFETY: Called by the game in place of `sqlite3_close`, with its argument.
    layer_of::<N>().map_or(SQLITE_MISUSE, |l| unsafe { l.close(db, false) })
}

unsafe extern "C" fn close_v2_hook<const N: usize>(db: Db) -> c_int {
    // SAFETY: Called by the game in place of `sqlite3_close_v2`, with its argument.
    layer_of::<N>().map_or(SQLITE_MISUSE, |l| unsafe { l.close(db, true) })
}

/// The hooks for `step`, `exec`, `close` and `close_v2` of library `N`.
fn hooks<const N: usize>() -> [usize; 4] {
    [
        step_hook::<N> as *const () as usize,
        exec_hook::<N> as *const () as usize,
        close_hook::<N> as *const () as usize,
        close_v2_hook::<N> as *const () as usize,
    ]
}

/// Hooks the library behind `api` in the first free slot, switched off.
fn install(mut api: SqliteApi, backend: &dyn HookBackend) -> Result<(), String> {
    let hooks = [hooks::<0>(), hooks::<1>(), hooks::<2>(), hooks::<3>()];
    let (slot, hooks) = INSTALLED
        .iter()
        .zip(hooks)
        .find(|(slot, _)| slot.get().is_none())
        .ok_or("the game has too many SQLite libraries")?;
    let targets = [
        api.step as usize,
        api.exec as usize,
        api.close as usize,
        api.close_v2 as usize,
    ];
    let mut originals = [0; 4];
    for ((target, hook), original) in targets.iter().zip(hooks).zip(&mut originals) {
        *original = backend.create(*target, hook)?;
    }
    // SAFETY: Each address runs the original function, with the same C signature.
    unsafe {
        api.step = core::mem::transmute::<usize, unsafe extern "C" fn(Stmt) -> c_int>(originals[0]);
        api.exec = core::mem::transmute::<
            usize,
            unsafe extern "C" fn(
                Db,
                *const c_char,
                ExecCallback,
                *mut c_void,
                *mut *mut c_char,
            ) -> c_int,
        >(originals[1]);
        api.close = core::mem::transmute::<usize, unsafe extern "C" fn(Db) -> c_int>(originals[2]);
        api.close_v2 =
            core::mem::transmute::<usize, unsafe extern "C" fn(Db) -> c_int>(originals[3]);
    }
    let layer = Layer::new(api);
    let _ = slot.set(Installed { layer, targets });
    Ok(())
}

/// What the player and the mods ask of the layer.
#[derive(Debug, Clone, Default)]
pub struct Wanted {
    /// `[database] live_patches`: the changes of the mods.
    pub plans: BTreeMap<VPath, PatchPlan>,
    /// `[database] list_tables`: note the names of the game's tables.
    pub list_tables: bool,
}

impl Wanted {
    fn nothing(&self) -> bool {
        self.plans.is_empty() && !self.list_tables
    }

    /// Says that nothing of this happens.
    fn refused(&self, why: &str) -> Event {
        let mods: std::collections::BTreeSet<String> = self
            .plans
            .values()
            .flat_map(|p| p.cells.iter().flat_map(|c| &c.contributions))
            .map(|c| c.mod_id.clone())
            .collect();
        let targets: Vec<&str> = self.plans.keys().map(VPath::as_str).collect();
        let what = if targets.is_empty() {
            "The game's tables cannot be listed".to_owned()
        } else {
            format!("Patches of {} do nothing", targets.join(", "))
        };
        Event::unchanged(format!("{what}, because {why}"), mods.into_iter().collect())
    }
}

/// Starts doing what is `wanted`, or follows a new set of patches. `backend` is `None` when the
/// player does not allow hooks in the game's code. Returns what to log.
pub fn start(mods_dir: &Path, wanted: Wanted, backend: Option<Box<dyn HookBackend>>) -> Vec<Event> {
    let _starting = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    let run = RUN.fetch_add(1, Ordering::AcqRel) + 1;
    if wanted.nothing() {
        follow(&wanted);
        return Vec::new();
    }
    let Some(backend) = backend else {
        return vec![wanted
            .refused("hooks in the game's code are switched off (`[safety] block_game_hooks`)")];
    };
    let mut events = Vec::new();
    let looked_at = look(mods_dir, &*backend, &mut events);
    if installed().next().is_some() {
        events.extend(switch_on(&wanted, &*backend));
    } else if looked_at == 0 {
        events.push(wanted.refused(NOT_FOUND));
    } else {
        events.push(Event::info(
            "Found no SQLite library in the game yet. Looking again while it loads".to_owned(),
        ));
        let mods_dir = mods_dir.to_path_buf();
        let search = move || look_later(run, &mods_dir, &wanted, &*backend);
        let thread = std::thread::Builder::new().name("fablex-find-sqlite".to_owned());
        if let Err(why) = thread.spawn(search) {
            events.push(Event::info(format!("Cannot look again: {why}")));
        }
    }
    events
}

const NOT_FOUND: &str = "FableExt found no SQLite library in the game";

/// Looks through the game's modules, unless a library was found before. Returns their number.
fn look(mods_dir: &Path, backend: &dyn HookBackend, events: &mut Vec<Event>) -> usize {
    let mut modules = 0;
    if installed().next().is_none() {
        let exe = std::env::current_exe().ok();
        forzatech_bridge::for_each_game_module(
            exe.as_deref().and_then(Path::parent),
            mods_dir,
            &mut |module, image, base| {
                modules += 1;
                find_and_install(module, image, base, backend, events);
            },
        );
    }
    modules
}

fn look_later(run: u64, mods_dir: &Path, wanted: &Wanted, backend: &dyn HookBackend) {
    let late = |events: Vec<Event>| {
        let mut all = LATE_EVENTS.lock().unwrap_or_else(|e| e.into_inner());
        all.extend(events);
    };
    for pause in LOOK_AGAIN {
        std::thread::sleep(pause);
        let _starting = STARTING.lock().unwrap_or_else(|e| e.into_inner());
        if RUN.load(Ordering::Acquire) != run {
            return;
        }
        let mut events = Vec::new();
        look(mods_dir, backend, &mut events);
        let found = installed().next().is_some();
        if found {
            events.extend(switch_on(wanted, backend));
        }
        late(events);
        if found {
            return;
        }
    }
    late(vec![wanted.refused(NOT_FOUND)]);
}

/// Gives every library found its work, and switches the hooks on.
fn switch_on(wanted: &Wanted, backend: &dyn HookBackend) -> Vec<Event> {
    follow(wanted);
    let mut events = Vec::new();
    for hooked in installed() {
        let on: Result<(), String> = hooked.targets.iter().try_for_each(|t| backend.enable(*t));
        if let Err(why) = on {
            for target in hooked.targets {
                let _ = backend.disable(target);
            }
            events.push(wanted.refused(&format!("the hooks failed: {why}")));
        }
    }
    events
}

fn find_and_install(
    module: &str,
    image: &[u8],
    base: u64,
    backend: &dyn HookBackend,
    events: &mut Vec<Event>,
) {
    let started = Instant::now();
    let Ok(pe) = PeImage::from_mapped(image, base) else {
        return;
    };
    for library in sledgehammer_scan::find_sqlite(&pe) {
        let version = library.version_text();
        // SAFETY: Found in the copy of this very module, which is loaded at `base` and which the
        // game does not unload: it is the game's EXE or a library loaded before the game started.
        let hooked = unsafe { SqliteApi::from_library(base as usize, &library) }
            .and_then(|api| install(api, backend));
        events.push(match hooked {
            Ok(()) => Event::info(format!(
                "Found SQLite {version} in {module}, in {} ms",
                started.elapsed().as_millis()
            )),
            Err(why) => Event::info(format!(
                "SQLite {version} in {module} cannot be used: {why}"
            )),
        });
    }
}

fn follow(wanted: &Wanted) {
    for hooked in installed() {
        hooked.layer.set_plans(&wanted.plans);
        hooked.layer.set_listing(wanted.list_tables);
    }
}

/// What happened since the last call, for the log.
#[must_use]
pub fn take_events() -> Vec<Event> {
    let late = std::mem::take(&mut *LATE_EVENTS.lock().unwrap_or_else(|e| e.into_inner()));
    let layers = installed().flat_map(|i| i.layer.take_events());
    late.into_iter().chain(layers).collect()
}

/// Writes [`TABLES_FILE`] when the game opened a database that is not in it yet.
///
/// # Errors
/// Says why the file cannot be written.
pub fn write_tables(mods_dir: &Path) -> Result<Option<Event>, String> {
    let mut new = false;
    let mut databases = Vec::new();
    for hooked in installed() {
        let (more, found) = hooked.layer.databases();
        new |= more;
        databases.extend(found);
    }
    if !new {
        return Ok(None);
    }
    let file = mods_dir.join(TABLES_FILE);
    let text = serde_json::to_string_pretty(&serde_json::json!({ "databases": databases }))
        .map_err(|e| e.to_string())?;
    let write = || {
        std::fs::create_dir_all(file.parent().unwrap_or(mods_dir))?;
        std::fs::write(&file, text)
    };
    write().map_err(|e| format!("{TABLES_FILE} cannot be written: {e}"))?;
    let tables: usize = databases.iter().map(|d| d.tables.len()).sum();
    Ok(Some(Event::info(format!(
        "Listed {tables} tables of {} databases in {TABLES_FILE}",
        databases.len()
    ))))
}

/// Switches the hooks off. Copies that are in place stay until the game closes the connection.
pub fn stop(backend: &dyn HookBackend) {
    let _starting = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    RUN.fetch_add(1, Ordering::AcqRel);
    follow(&Wanted::default());
    for target in installed().flat_map(|i| i.targets) {
        let _ = backend.disable(target);
    }
}
