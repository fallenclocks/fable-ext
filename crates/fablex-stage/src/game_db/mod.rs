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
mod plan;
#[cfg(test)]
mod tests;

use core::ffi::{c_char, c_int, c_void};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use fablex_addrlib::PeImage;
use fablex_bridge_api::VPath;
use fablex_scene::PatchPlan;

pub use api::{Db, ExecCallback, SqliteApi, Stmt};
pub use layer::{Forgotten, Layer, MAX_BYTES, MAX_ROWS};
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

/// Starts changing the databases in `plans`, or follows new plans. `backend` is `None` when the
/// player does not allow hooks in the game's code. Returns what to log.
pub fn start(
    mods_dir: &Path,
    plans: &BTreeMap<VPath, PatchPlan>,
    backend: Option<&dyn HookBackend>,
) -> Vec<Event> {
    let _starting = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    if plans.is_empty() {
        set_plans(plans);
        return Vec::new();
    }
    let nothing = |why: &str| {
        let mods = plans.values().flat_map(|p| {
            let cells = p.cells.iter().flat_map(|c| &c.contributions);
            cells.map(|c| c.mod_id.clone())
        });
        let targets: Vec<&str> = plans.keys().map(VPath::as_str).collect();
        Event::unchanged(
            format!(
                "Patches of {} do nothing, because {why}",
                targets.join(", ")
            ),
            mods.collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect(),
        )
    };
    let Some(backend) = backend else {
        return vec![nothing(
            "hooks in the game's code are switched off (`[safety] block_game_hooks`)",
        )];
    };
    let mut events = Vec::new();
    if installed().next().is_none() {
        let game_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.to_path_buf()));
        forzatech_bridge::for_each_game_module(
            game_dir.as_deref(),
            mods_dir,
            &mut |module, image, base| {
                find_and_install(module, image, base, backend, &mut events);
            },
        );
    }
    if installed().next().is_none() {
        events.push(nothing("FableExt found no SQLite library in the game"));
        return events;
    }
    set_plans(plans);
    for hooked in installed() {
        let on: Result<(), String> = hooked.targets.iter().try_for_each(|t| backend.enable(*t));
        if let Err(why) = on {
            for target in hooked.targets {
                let _ = backend.disable(target);
            }
            events.push(nothing(&format!("the hooks failed: {why}")));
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

/// Follows a new set of patches, such as after a mod was switched off.
pub fn set_plans(plans: &BTreeMap<VPath, PatchPlan>) {
    for hooked in installed() {
        hooked.layer.set_plans(plans);
    }
}

/// What happened since the last call, for the log.
#[must_use]
pub fn take_events() -> Vec<Event> {
    installed().flat_map(|i| i.layer.take_events()).collect()
}

/// Switches the hooks off. Copies that are in place stay until the game closes the connection.
pub fn stop(backend: &dyn HookBackend) {
    let _starting = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    set_plans(&BTreeMap::new());
    for target in installed().flat_map(|i| i.targets) {
        let _ = backend.disable(target);
    }
}
