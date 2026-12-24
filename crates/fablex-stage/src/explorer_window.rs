//! The game object explorer window (`fablex.explorer`): the same read-only data as the
//! console's `types`, `type`, `ids` and `inspect` commands, searchable, with copy buttons.
//!
//! In the game, [`GameExplorer`] lists IDs at once and indexes the game's RTTI types on a
//! background thread the first time types are asked for, from a fresh copy of the game
//! image, so boot pays nothing and the copy is dropped once the index is built. Nothing
//! here writes game memory.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock};

use fablex_addrlib::{Addressing as _, Catalog, CatalogExplorer, PeImage};
use fablex_bridge_api::{
    Explorer, ExplorerId, InputTextOptions, InstanceRef, KeyChord, ObjectView, OverlayUiRegistry,
    TypeDetail, TypeSummary, UiWindowHandle, WidgetUi, WindowDrawCallback, WindowSpec,
};
use fablex_script::explorer_text;

use crate::addressing::AddressingHost;

/// Window id of the explorer.
pub const EXPLORER_WINDOW_ID: &str = "fablex.explorer";
/// Default toggle key.
pub const DEFAULT_EXPLORER_HOTKEY: &str = "F9";
/// Rows drawn at most per list; the filter narrows the rest.
pub const MAX_ROWS: usize = 300;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn current_cell() -> &'static RwLock<Option<Arc<dyn Explorer>>> {
    static CELL: OnceLock<RwLock<Option<Arc<dyn Explorer>>>> = OnceLock::new();
    CELL.get_or_init(|| RwLock::new(None))
}

/// Makes `explorer` the one the window draws (Stage 1).
pub fn attach(explorer: Arc<dyn Explorer>) {
    *current_cell().write().unwrap_or_else(|e| e.into_inner()) = Some(explorer);
}

/// Forgets the explorer (shutdown).
pub fn detach() {
    *current_cell().write().unwrap_or_else(|e| e.into_inner()) = None;
}

/// The attached explorer, if any.
#[must_use]
pub fn current() -> Option<Arc<dyn Explorer>> {
    current_cell()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Copies the game image for indexing: `(bytes, load base)`.
pub type ImageSource = Arc<dyn Fn() -> Option<(Vec<u8>, u64)> + Send + Sync>;

/// The in-game explorer: IDs right away, RTTI types after a background index.
pub struct GameExplorer {
    host: Arc<AddressingHost>,
    ids_only: CatalogExplorer,
    full: Arc<OnceLock<Result<CatalogExplorer, String>>>,
    started: AtomicBool,
    image: ImageSource,
}

impl std::fmt::Debug for GameExplorer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GameExplorer")
            .field("indexed", &self.full.get().is_some())
            .finish_non_exhaustive()
    }
}

fn label_for(host: &AddressingHost) -> String {
    host.resolution().map_or_else(
        || "game (no ID table)".to_owned(),
        |r| format!("game, {}", r.build_label()),
    )
}

impl GameExplorer {
    /// Wraps the addressing host. `image` copies the game image when indexing starts.
    #[must_use]
    pub fn new(host: Arc<AddressingHost>, image: ImageSource) -> Self {
        let table = host.table();
        let catalog = Catalog::build(
            &label_for(&host),
            None,
            host.load_base(),
            table.as_deref(),
            host.resolution(),
            &|module| host.library_base(module),
        );
        let ids_only = CatalogExplorer::new(Arc::new(catalog), host.memory());
        Self {
            host,
            ids_only,
            full: Arc::new(OnceLock::new()),
            started: AtomicBool::new(false),
            image,
        }
    }

    /// For the running game: copies the main module.
    #[must_use]
    pub fn for_game(host: Arc<AddressingHost>) -> Self {
        Self::new(host, Arc::new(forzatech_bridge::copy_main_module_image))
    }

    /// Starts the background index if it has not started.
    pub fn start_indexing(&self) {
        if self.started.swap(true, Ordering::AcqRel) {
            return;
        }
        let host = Arc::clone(&self.host);
        let full = Arc::clone(&self.full);
        let image = Arc::clone(&self.image);
        let spawn = std::thread::Builder::new()
            .name("fablex-explorer-index".to_owned())
            .spawn(move || {
                let result = match image() {
                    None => Err("the game image is not available on this platform".to_owned()),
                    Some((bytes, base)) => match PeImage::from_mapped(&bytes, base) {
                        Err(e) => Err(format!("game image unreadable: {e}")),
                        Ok(pe) => {
                            let table = host.table();
                            let catalog = Catalog::build(
                                &label_for(&host),
                                Some(&pe),
                                base,
                                table.as_deref(),
                                host.resolution(),
                                &|module| host.library_base(module),
                            );
                            Ok(CatalogExplorer::new(Arc::new(catalog), host.memory()))
                        }
                    },
                };
                let _ = full.set(result);
            });
        if let Err(e) = spawn {
            let _ = self.full.set(Err(format!("could not start indexing: {e}")));
        }
    }

    /// Blocks until the index is built (tests and the self-test).
    pub fn wait_indexed(
        &self,
        timeout: std::time::Duration,
    ) -> Option<&Result<CatalogExplorer, String>> {
        self.start_indexing();
        let until = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < until {
            if let Some(r) = self.full.get() {
                return Some(r);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        self.full.get()
    }

    fn full(&self) -> Option<&CatalogExplorer> {
        self.start_indexing();
        self.full.get().and_then(|r| r.as_ref().ok())
    }

    fn best(&self) -> &CatalogExplorer {
        self.full().unwrap_or(&self.ids_only)
    }
}

impl Explorer for GameExplorer {
    fn source_label(&self) -> String {
        match self.full.get() {
            Some(Err(e)) => format!("{} (types unavailable: {e})", self.ids_only.source_label()),
            _ => self.best().source_label(),
        }
    }
    fn indexing(&self) -> bool {
        self.started.load(Ordering::Acquire) && self.full.get().is_none()
    }
    fn types(&self, filter: &str) -> Vec<TypeSummary> {
        self.best().types(filter)
    }
    fn type_detail(&self, name: &str) -> Option<TypeDetail> {
        self.best().type_detail(name)
    }
    fn ids(&self, filter: &str) -> Vec<ExplorerId> {
        self.ids_only.ids(filter)
    }
    fn instances(&self, type_name: &str) -> Vec<InstanceRef> {
        self.best().instances(type_name)
    }
    fn inspect(&self, target: &str) -> Result<ObjectView, String> {
        self.best().inspect(target)
    }
}

/// Parses `ui.explorer_hotkey`, falling back to the default (and saying why) when invalid.
#[must_use]
pub fn parse_hotkey(text: Option<&str>) -> (KeyChord, Option<String>) {
    let default = KeyChord::parse(DEFAULT_EXPLORER_HOTKEY).expect("default hotkey parses");
    match text {
        None => (default, None),
        Some(t) => match KeyChord::parse(t) {
            Ok(k) => (k, None),
            Err(e) => (
                default,
                Some(format!("{e}; using {DEFAULT_EXPLORER_HOTKEY}")),
            ),
        },
    }
}

/// The explorer's window description.
#[must_use]
pub fn window_spec(hotkey: KeyChord) -> WindowSpec {
    let mut spec = WindowSpec::interactive(EXPLORER_WINDOW_ID, "FableExt Explorer");
    spec.toggle_key = Some(hotkey);
    spec.default_pos = [0.40, 0.05];
    spec.default_size = [0.55, 0.70];
    spec
}

/// Per-window UI state.
#[derive(Debug, Default)]
pub struct UiState {
    type_filter: String,
    id_filter: String,
    selected: Option<String>,
    inspect_target: String,
    object: Option<Result<ObjectView, String>>,
    /// Cached type list for the current filter (re-queried when the filter changes).
    types_cache: Option<(String, Vec<TypeSummary>)>,
    /// Cached ID list for the current filter (re-queried when the filter changes).
    ids_cache: Option<(String, Vec<ExplorerId>)>,
    detail_cache: Option<(String, Option<TypeDetail>, Vec<InstanceRef>)>,
    /// Optional tab to focus on the next frame (e.g. `"Inspect"` after clicking Inspect on an instance).
    pending_tab: Option<&'static str>,
}

/// Registers the explorer window with the overlay.
pub fn register(registry: &OverlayUiRegistry, hotkey: KeyChord) -> Result<UiWindowHandle, String> {
    let state = Arc::new(Mutex::new(UiState::default()));
    let cb: WindowDrawCallback = Arc::new(move |ui: &mut dyn WidgetUi| {
        draw(ui, &mut lock(&state), current().as_deref());
    });
    registry
        .register_window(
            crate::console_window::CONSOLE_OWNER,
            window_spec(hotkey),
            cb,
        )
        .map_err(|e| e.to_string())
}

fn copy_button(ui: &mut dyn WidgetUi, text: &str) {
    ui.same_line();
    if ui.small_button(&format!("Copy##{text}")) {
        ui.set_clipboard(text);
    }
}

/// Draws one frame of the explorer.
pub fn draw(ui: &mut dyn WidgetUi, st: &mut UiState, explorer: Option<&dyn Explorer>) {
    let Some(ex) = explorer else {
        ui.text_disabled("The explorer is waiting for mods to load.");
        return;
    };
    ui.text_disabled(&format!("Source: {}  (read-only)", ex.source_label()));
    let want_tab = st.pending_tab.take();
    ui.tab_bar("explorer_tabs", &mut |ui| {
        ui.tab_item_selected("Types", want_tab == Some("Types"), &mut |ui| {
            draw_types(ui, st, ex)
        });
        ui.tab_item_selected("IDs", want_tab == Some("IDs"), &mut |ui| {
            draw_ids(ui, st, ex)
        });
        ui.tab_item_selected("Inspect", want_tab == Some("Inspect"), &mut |ui| {
            draw_inspect(ui, st, ex)
        });
    });
}

fn draw_types(ui: &mut dyn WidgetUi, st: &mut UiState, ex: &dyn Explorer) {
    ui.input_text(
        "##type_filter",
        &mut st.type_filter,
        InputTextOptions {
            hint: Some("filter types, e.g. Player"),
            width: Some(-1.0),
            ..InputTextOptions::default()
        },
    );
    let stale = st
        .types_cache
        .as_ref()
        .is_none_or(|(f, list)| f != &st.type_filter || (list.is_empty() && ex.indexing()));
    if stale {
        st.types_cache = Some((st.type_filter.clone(), ex.types(&st.type_filter)));
    }
    let types = st
        .types_cache
        .as_ref()
        .map(|(_, t)| t.clone())
        .unwrap_or_default();
    if types.is_empty() {
        ui.text_disabled(if ex.indexing() {
            "Indexing the game's types..."
        } else {
            "No matching types."
        });
    } else {
        ui.text_disabled(&format!("{} types", types.len()));
    }
    let mut clicked = None;
    let list_h = 180.0 * ui.ui_scale().max(0.5);
    ui.child("type_list", [0.0, list_h], true, &mut |ui| {
        for t in types.iter().take(MAX_ROWS) {
            let label = format!("{}  ({} slots)##t{}", t.name, t.slot_count, t.decorated);
            if ui.selectable(&label, st.selected.as_deref() == Some(t.name.as_str())) {
                clicked = Some(t.name.clone());
            }
        }
        if types.len() > MAX_ROWS {
            ui.text_disabled(&format!(
                "... {} more; type to filter",
                types.len() - MAX_ROWS
            ));
        }
    });
    if let Some(name) = clicked {
        st.selected = Some(name);
        st.detail_cache = None;
    }
    let Some(name) = st.selected.clone() else {
        return;
    };
    if st.detail_cache.as_ref().is_none_or(|(n, ..)| n != &name) {
        let detail = ex.type_detail(&name);
        let inst = ex.instances(&name);
        st.detail_cache = Some((name.clone(), detail, inst));
    }
    let Some((_, detail, instances)) = st.detail_cache.clone() else {
        return;
    };
    ui.separator();
    let Some(d) = detail else {
        ui.text_disabled("Type not found.");
        return;
    };
    ui.text(&d.summary.name);
    copy_button(ui, &d.summary.name);
    if !d.summary.decorated.is_empty() {
        ui.text_disabled(&d.summary.decorated);
        copy_button(ui, &d.summary.decorated);
    }
    ui.child("type_detail", [0.0, 0.0], false, &mut |ui| {
        for line in explorer_text::type_detail_lines(&d, &[])
            .into_iter()
            .skip(1)
        {
            ui.text(&line);
        }
        for f in &d.fields {
            ui.text_disabled(&f.id);
            copy_button(ui, &f.id);
        }
        for id in &d.ids {
            if !d.fields.iter().any(|f| &f.id == id) {
                ui.text_disabled(id);
                copy_button(ui, id);
            }
        }
        for i in &instances {
            ui.text(&format!("instance 0x{:X} (via {})", i.address, i.via));
            ui.same_line();
            if ui.small_button(&format!("Inspect##i{:X}", i.address)) {
                st.inspect_target = format!("0x{:X}", i.address);
                st.object = Some(ex.inspect(&st.inspect_target));
                st.pending_tab = Some("Inspect");
            }
        }
    });
}

fn draw_ids(ui: &mut dyn WidgetUi, st: &mut UiState, ex: &dyn Explorer) {
    ui.input_text(
        "##id_filter",
        &mut st.id_filter,
        InputTextOptions {
            hint: Some("filter IDs, e.g. player."),
            width: Some(-1.0),
            ..InputTextOptions::default()
        },
    );
    let ids_stale = st
        .ids_cache
        .as_ref()
        .is_none_or(|(f, _)| f != &st.id_filter);
    if ids_stale {
        st.ids_cache = Some((st.id_filter.clone(), ex.ids(&st.id_filter)));
    }
    let ids = st
        .ids_cache
        .as_ref()
        .map(|(_, list)| list.as_slice())
        .unwrap_or(&[]);
    ui.text_disabled(&format!("{} IDs", ids.len()));
    ui.child("id_list", [0.0, 0.0], true, &mut |ui| {
        for (row, line) in ids.iter().zip(explorer_text::id_lines(ids)).take(MAX_ROWS) {
            if row.resolved {
                ui.text(&line);
            } else {
                ui.text_colored([1.0, 0.6, 0.4, 1.0], &line);
            }
            if !row.description.is_empty() {
                ui.tooltip(&row.description);
            }
            copy_button(ui, &row.name);
        }
    });
}

fn draw_inspect(ui: &mut dyn WidgetUi, st: &mut UiState, ex: &dyn Explorer) {
    let r = ui.input_text(
        "##inspect_target",
        &mut st.inspect_target,
        InputTextOptions {
            hint: Some("0x address or data ID, e.g. world.player_singleton"),
            enter_returns_true: true,
            width: Some(-150.0),
            ..InputTextOptions::default()
        },
    );
    ui.same_line();
    let refresh = ui.button("Inspect");
    if (r.submitted || refresh) && !st.inspect_target.trim().is_empty() {
        st.object = Some(ex.inspect(&st.inspect_target));
    }
    match &st.object {
        None => ui.text_disabled("Read-only: values are read when you press Inspect."),
        Some(Err(e)) => ui.text_colored([1.0, 0.4, 0.4, 1.0], e),
        Some(Ok(view)) => {
            let lines = explorer_text::object_lines(view);
            ui.child("object", [0.0, 0.0], true, &mut |ui| {
                for l in &lines {
                    ui.text(l);
                }
            });
        }
    }
}

// ----------------------------------------------------------------------------
// Self-test case explorer.index
// ----------------------------------------------------------------------------

const CASE_INDEX: &str = "explorer.index";
static TEST_SINCE: Mutex<Option<u64>> = Mutex::new(None);

/// One self-test tick for `explorer.index`: the type index builds from the running game
/// and game memory is readable (the image header at the load base). Runtime lock held.
pub fn selftest_step(frame: u64) {
    use crate::selftest::{mark_started, runtime_result, waits_for, Status};
    if !waits_for(CASE_INDEX) {
        return;
    }
    let mut since = lock(&TEST_SINCE);
    let Some(ex) = current() else {
        if frame > 600 {
            runtime_result(
                CASE_INDEX,
                Status::Fail,
                "no explorer was attached at Stage 1",
                frame,
            );
        }
        return;
    };
    let start = *since.get_or_insert_with(|| {
        mark_started(CASE_INDEX, frame);
        frame
    });
    let types = ex.types("");
    if ex.indexing() {
        if frame.saturating_sub(start) > 3600 {
            runtime_result(
                CASE_INDEX,
                Status::Fail,
                "type index not built after 3600 frames",
                frame,
            );
        }
        return;
    }
    let label = ex.source_label();
    if label.contains("not available on this platform") {
        runtime_result(CASE_INDEX, Status::Skip, &label, frame);
        return;
    }
    if label.contains("types unavailable") {
        runtime_result(CASE_INDEX, Status::Fail, &label, frame);
        return;
    }
    // Memory: the image's own "MZ" through the same checked reader the field accessors use.
    let mem = crate::addressing::active().and_then(|h| {
        let m = h.memory()?;
        let mut b = [0u8; 2];
        Some(m.read(h.load_base(), &mut b).map(|()| b))
    });
    match mem {
        Some(Ok(b)) if &b == b"MZ" => {}
        Some(Ok(b)) => {
            return runtime_result(
                CASE_INDEX,
                Status::Fail,
                &format!("image header read as {b:02X?}, not MZ"),
                frame,
            )
        }
        Some(Err(e)) => {
            return runtime_result(
                CASE_INDEX,
                Status::Fail,
                &format!("memory read failed: {e}"),
                frame,
            )
        }
        None => {
            return runtime_result(
                CASE_INDEX,
                Status::Skip,
                "no checked memory access in this runtime",
                frame,
            )
        }
    }
    let ids = ex.ids("").len();
    if types.is_empty() {
        runtime_result(
            CASE_INDEX,
            Status::Skip,
            &format!("index built but no MSVC RTTI classes found in this EXE; {ids} IDs listed"),
            frame,
        );
        return;
    }
    let with_slots = types.iter().filter(|t| t.slot_count > 0).count();
    let example = types
        .iter()
        .max_by_key(|t| t.slot_count)
        .map(|t| format!("{} ({} slots)", t.name, t.slot_count))
        .unwrap_or_default();
    runtime_result(
        CASE_INDEX,
        Status::Pass,
        &format!(
            "{} RTTI types ({with_slots} with vtable slots), {} frames to index; largest {example}; {ids} IDs; memory reads OK",
            types.len(),
            frame.saturating_sub(start)
        ),
        frame,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use fablex_addrlib::MockWorld;
    use fablex_bridge_api::RecordingUi;

    fn mock() -> Arc<dyn Explorer> {
        Arc::new(fablex_addrlib::mock_explorer(Arc::new(MockWorld::new(
            0, 0,
        ))))
    }

    #[test]
    fn waiting_without_explorer() {
        let mut ui = RecordingUi::new();
        draw(&mut ui, &mut UiState::default(), None);
        assert!(ui.drew("text_disabled:The explorer is waiting for mods to load."));
    }

    #[test]
    fn types_tab_filters_selects_and_copies() {
        let ex = mock();
        let mut st = UiState::default();
        let mut ui = RecordingUi::new();
        ui.type_text("##type_filter", "char", false);
        draw(&mut ui, &mut st, Some(ex.as_ref()));
        assert!(ui.drew("text_disabled:2 types"), "{:?}", ui.log);
        let mut ui = RecordingUi::new();
        ui.click("game::PlayerCharacter  (3 slots)##t.?AVPlayerCharacter@game@@");
        draw(&mut ui, &mut st, Some(ex.as_ref()));
        let mut ui = RecordingUi::new();
        ui.click("Copy##character.health");
        draw(&mut ui, &mut st, Some(ex.as_ref()));
        assert!(ui.drew("clipboard:character.health"), "{:?}", ui.log);
        assert!(
            ui.entries("text:  bases: game::Character -> game::Actor")
                .len()
                == 1
        );
        // The instance button fills the Inspect tab.
        let mut ui = RecordingUi::new();
        ui.click("Inspect##i200000000");
        draw(&mut ui, &mut st, Some(ex.as_ref()));
        assert_eq!(st.inspect_target, "0x200000000");
        assert!(matches!(st.object, Some(Ok(_))));
    }

    #[test]
    fn ids_and_inspect_tabs() {
        let ex = mock();
        let mut st = UiState::default();
        let mut ui = RecordingUi::new();
        ui.selected_tabs
            .insert("explorer_tabs".into(), "IDs".into());
        ui.type_text("##id_filter", "gold", false);
        ui.click("Copy##player.gold");
        draw(&mut ui, &mut st, Some(ex.as_ref()));
        assert!(ui.drew("text_disabled:1 IDs"), "{:?}", ui.log);
        assert!(ui.drew("clipboard:player.gold"));

        let mut ui = RecordingUi::new();
        ui.selected_tabs
            .insert("explorer_tabs".into(), "Inspect".into());
        ui.type_text("##inspect_target", "world.player_singleton", true);
        draw(&mut ui, &mut st, Some(ex.as_ref()));
        assert!(
            ui.drew("text:0x200000000  game::PlayerCharacter"),
            "{:?}",
            ui.log
        );
        assert!(ui.drew("text:  +0x1A0  player.gold = 250"));
    }

    #[test]
    fn game_explorer_indexes_in_the_background() {
        use crate::addressing::{AddressingBoot, UnsupportedBackend, ID_TABLE_RELATIVE_PATH};
        let world = Arc::new(MockWorld::new(0, 0));
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("_bin")).unwrap();
        std::fs::write(
            dir.path().join(ID_TABLE_RELATIVE_PATH),
            MockWorld::table().to_json().unwrap(),
        )
        .unwrap();
        let mapped = world.image_mapped();
        let (host, _) = AddressingHost::boot(
            AddressingBoot {
                mods_dir: dir.path(),
                build: fablex_bridge_api::GameBuildInfo::default(),
                image: Some((&mapped, world.load_base())),
            },
            Box::new(UnsupportedBackend),
        );
        let host = Arc::new(
            host.with_memory(Arc::clone(&world) as Arc<dyn fablex_bridge_api::MemoryAccess>),
        );
        let w2 = Arc::clone(&world);
        let ex = GameExplorer::new(
            Arc::clone(&host),
            Arc::new(move || Some((w2.image_mapped(), w2.load_base()))),
        );
        assert_eq!(ex.ids("").len(), 8, "IDs are there before indexing");
        assert!(!ex.indexing());
        assert!(ex
            .wait_indexed(std::time::Duration::from_secs(10))
            .unwrap()
            .is_ok());
        assert_eq!(ex.types("").len(), 4);
        assert!(
            ex.source_label().starts_with("game, table v1"),
            "{}",
            ex.source_label()
        );
        let v = ex.inspect("world.player_singleton").unwrap();
        assert_eq!(v.type_name.as_deref(), Some("game::PlayerCharacter"));

        let none = GameExplorer::new(host, Arc::new(|| None));
        assert!(none
            .wait_indexed(std::time::Duration::from_secs(10))
            .unwrap()
            .is_err());
        assert!(none.source_label().contains("types unavailable"));
        assert!(none.types("").is_empty());
        assert_eq!(none.ids("gold").len(), 1);
    }
}
