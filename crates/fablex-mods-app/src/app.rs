//! State and window contents of the app.
//!
//! Installing, removing, switching and listing live in [`fablex_cli::mod_library`], shared with
//! `fablex install` and `fablex mods`. This file only shows the results and asks before changes.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime};

use egui::{Color32, RichText, ScrollArea, Ui};
use fablex_cli::codes;
use fablex_cli::commands::doctor::{
    format_report_text, inspect_install, run_doctor, DoctorOptions, Status,
};
use fablex_cli::mod_library::{
    list_installed, remove_mod, set_mod_enabled, InstallPlan, InstalledMod, ModState, StagedInstall,
};
use fablex_cli::ModManager;
use fablex_scene::{Diagnostic, ModTrustLevel, Severity};

/// How often the window looks for changes made outside it (the game starting, F10 switches).
const POLL_INTERVAL: Duration = Duration::from_secs(2);

const GREEN: Color32 = Color32::from_rgb(130, 210, 150);
const YELLOW: Color32 = Color32::from_rgb(235, 205, 110);
const RED: Color32 = Color32::from_rgb(255, 130, 130);

/// The parts of Windows the app uses, replaceable in tests.
pub trait AppPlatform: std::fmt::Debug {
    /// Asks for a mod `.zip`.
    fn pick_mod_archive(&mut self) -> Option<PathBuf>;
    /// Asks for an unpacked mod folder.
    fn pick_mod_folder(&mut self) -> Option<PathBuf>;
    /// Opens a local folder or file in Explorer or its default program.
    fn open_local_path(&mut self, path: &Path) -> Result<(), String>;
    /// `true` while a running game has FableExt loaded.
    fn is_game_running(&self, mods_dir: &Path) -> bool;
    /// Moves a folder to the Recycle Bin.
    fn recycle(&self, path: &Path) -> Result<(), String>;
}

/// A finished background job.
enum Done {
    Staged(PathBuf, Result<(StagedInstall, Vec<Diagnostic>), String>),
    Doctor(String),
    IdTable(String),
}

/// An unpacked mod waiting for the player's answer.
#[derive(Debug)]
struct PendingInstall {
    staged: StagedInstall,
    problems: Vec<Diagnostic>,
}

/// State of the window.
#[derive(Debug)]
pub struct ModsApp {
    game_dir: Option<PathBuf>,
    mods_dir: Option<PathBuf>,
    mods: Vec<InstalledMod>,
    has_runtime: bool,
    game_running: bool,
    id_table: String,
    queue: VecDeque<PathBuf>,
    pending_install: Option<PendingInstall>,
    /// `mod_id` and name.
    pending_remove: Option<(String, String)>,
    doctor_report: Option<String>,
    /// Whether it is an error, and the text.
    message: Option<(bool, String)>,
    /// What the running foreground job is doing.
    busy: Option<String>,
    jobs: usize,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    seen: Vec<Option<SystemTime>>,
    last_poll: Instant,
    platform: Box<dyn AppPlatform>,
}

impl std::fmt::Debug for Done {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Staged(..) => "Staged",
            Self::Doctor(_) => "Doctor",
            Self::IdTable(_) => "IdTable",
        })
    }
}

impl ModsApp {
    /// Opens the mods folder of `game_dir` and queues `sources` (files dropped onto the program).
    #[must_use]
    pub fn new(
        game_dir: Option<PathBuf>,
        sources: Vec<PathBuf>,
        platform: Box<dyn AppPlatform>,
    ) -> Self {
        let (tx, rx) = channel();
        let mut app = Self {
            mods_dir: game_dir.as_ref().map(|g| g.join("FableExtMods")),
            game_dir,
            mods: Vec::new(),
            has_runtime: false,
            game_running: false,
            id_table: "checking…".to_owned(),
            queue: sources.into(),
            pending_install: None,
            pending_remove: None,
            doctor_report: None,
            message: None,
            busy: None,
            jobs: 0,
            tx,
            rx,
            seen: Vec::new(),
            last_poll: Instant::now(),
            platform,
        };
        app.refresh();
        app
    }

    /// Waits for background jobs and applies their results. For tests.
    pub fn finish_jobs(&mut self) {
        loop {
            self.start_next_install();
            if self.jobs == 0 {
                return;
            }
            if let Ok(done) = self.rx.recv() {
                self.apply(done);
            }
        }
    }

    fn doctor_options(&self, no_hash: bool) -> DoctorOptions {
        DoctorOptions {
            game_dir: self.game_dir.clone(),
            mods_dir: self.mods_dir.clone(),
            exe: None,
            mod_manager: Some(ModManager::Auto),
            no_hash,
            reset_asset_strikes: false,
        }
    }

    fn spawn(&mut self, job: impl FnOnce() -> Done + Send + 'static) {
        self.jobs += 1;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(job());
        });
    }

    fn refresh(&mut self) {
        self.reload_list();
        if self.mods_dir.is_none() {
            self.id_table = "game folder not found".to_owned();
            return;
        }
        let opts = self.doctor_options(true);
        self.spawn(move || {
            let report = inspect_install(&opts);
            let text = report.checks.iter().find(|c| c.id == "id_table").map_or(
                "unknown".to_owned(),
                |c| match c.status {
                    Status::Ok | Status::Info => c.title.clone(),
                    Status::Warn | Status::Fail => format!("⚠ {}", c.title),
                },
            );
            Done::IdTable(text)
        });
    }

    fn reload_list(&mut self) {
        let Some(dir) = &self.mods_dir else { return };
        self.has_runtime = dir.join("_bin/fablex_core.dll").is_file();
        self.game_running = self.platform.is_game_running(dir);
        self.mods = list_installed(dir);
        self.seen = fingerprint(dir);
    }

    /// Cheap look for outside changes; reads the mods again only when something changed.
    fn poll(&mut self) {
        self.last_poll = Instant::now();
        let Some(dir) = &self.mods_dir else { return };
        self.game_running = self.platform.is_game_running(dir);
        if fingerprint(dir) != self.seen {
            self.reload_list();
        }
    }

    fn apply(&mut self, done: Done) {
        self.jobs -= 1;
        match done {
            Done::IdTable(text) => self.id_table = text,
            Done::Doctor(text) => {
                self.busy = None;
                self.doctor_report = Some(text);
            }
            Done::Staged(source, result) => {
                self.busy = None;
                match result {
                    Ok((staged, problems)) => {
                        self.pending_install = Some(PendingInstall { staged, problems });
                    }
                    Err(e) => self.fail(format!("{} was not installed: {e}", file_name(&source))),
                }
            }
        }
    }

    fn fail(&mut self, text: String) {
        self.message = Some((true, text));
    }

    fn start_next_install(&mut self) {
        if self.busy.is_some() || self.pending_install.is_some() || self.queue.is_empty() {
            return;
        }
        let Some(mods_dir) = self.mods_dir.clone() else {
            self.queue.clear();
            return;
        };
        if self.platform.is_game_running(&mods_dir) {
            self.queue.clear();
            self.game_running = true;
            self.fail("Close the game before you install mods.".to_owned());
            return;
        }
        let Some(source) = self.queue.pop_front() else {
            return;
        };
        self.busy = Some(format!("Reading {}…", file_name(&source)));
        self.spawn(move || {
            let result = stage(&source, &mods_dir);
            Done::Staged(source, result)
        });
    }

    /// Draws the window. Called by [`eframe::App::ui`] and by the tests.
    pub fn render(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        while let Ok(done) = self.rx.try_recv() {
            self.apply(done);
        }
        if self.last_poll.elapsed() >= POLL_INTERVAL {
            self.poll();
        }
        let dropped = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect::<Vec<_>>()
        });
        self.queue.extend(dropped);
        self.start_next_install();

        egui::Panel::top("toolbar").show(ui, |ui| self.toolbar(ui));
        egui::Panel::bottom("status").show(ui, |ui| self.status_line(ui));
        egui::CentralPanel::default().show(ui, |ui| {
            self.notices(ui);
            self.mod_list(ui);
        });
        self.install_dialog(&ctx);
        self.remove_dialog(&ctx);
        self.doctor_dialog(&ctx);
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let blocked = self.change_blocked();
            let can_install = blocked.is_none() && self.busy.is_none();
            let hint = blocked.unwrap_or("Wait for the current job to finish.");
            if ui
                .add_enabled(can_install, egui::Button::new("Install mod…"))
                .on_disabled_hover_text(hint)
                .on_hover_text("Choose a mod's .zip file")
                .clicked()
            {
                let picked = self.platform.pick_mod_archive();
                self.queue.extend(picked);
            }
            if ui
                .add_enabled(can_install, egui::Button::new("Install folder…"))
                .on_disabled_hover_text(hint)
                .on_hover_text("Choose the folder of a mod you unpacked yourself")
                .clicked()
            {
                let picked = self.platform.pick_mod_folder();
                self.queue.extend(picked);
            }
            ui.separator();
            let found = self.mods_dir.is_some();
            if ui
                .add_enabled(found, egui::Button::new("Open mods folder"))
                .clicked()
            {
                self.open(Path::new(""));
            }
            if ui
                .add_enabled(found, egui::Button::new("Open log"))
                .clicked()
            {
                self.open(Path::new("_runtime/logs/fablex.jsonl"));
            }
            if ui
                .add_enabled(
                    found && self.busy.is_none(),
                    egui::Button::new("Run doctor"),
                )
                .on_hover_text("Check the FableExt installation")
                .clicked()
            {
                self.busy = Some("Checking the installation…".to_owned());
                let opts = self.doctor_options(false);
                self.spawn(move || Done::Doctor(format_report_text(&run_doctor(&opts))));
            }
            if ui.button("Refresh").clicked() {
                self.refresh();
            }
        });
        ui.add_space(4.0);
    }

    /// Why installing and removing are off right now.
    fn change_blocked(&self) -> Option<&'static str> {
        if self.mods_dir.is_none() {
            Some("The game folder was not found.")
        } else if self.game_running {
            Some("Close the game first.")
        } else {
            None
        }
    }

    fn open(&mut self, relative: &Path) {
        if let Some(dir) = &self.mods_dir {
            if let Err(e) = self.platform.open_local_path(&dir.join(relative)) {
                self.fail(e);
            }
        }
    }

    fn status_line(&self, ui: &mut Ui) {
        ui.add_space(3.0);
        ui.horizontal_wrapped(|ui| {
            let folder = self
                .game_dir
                .as_deref()
                .map_or_else(|| "not found".to_owned(), |p| p.display().to_string());
            ui.label(format!("Game folder: {folder}"));
            ui.separator();
            ui.label(format!("FableExt {}", fablex_cli::CLI_VERSION));
            ui.separator();
            ui.label(format!("ID table: {}", self.id_table));
        });
        ui.add_space(3.0);
    }

    fn notices(&mut self, ui: &mut Ui) {
        if self.game_running {
            banner(ui, Color32::from_rgb(78, 56, 16), |ui| {
                ui.label(
                    "The game is running. Switches apply the next time it starts. \
                     Close it to install or remove mods.",
                );
            });
        }
        if self.mods_dir.is_some() && !self.has_runtime {
            banner(ui, Color32::from_rgb(78, 56, 16), |ui| {
                ui.label(
                    "FableExt itself is not installed in this folder, so mods here will not load. \
                     If you use Mod Organizer 2 or Vortex, install mods there instead.",
                );
            });
        }
        if let Some((is_error, text)) = self.message.clone() {
            let fill = if is_error {
                Color32::from_rgb(92, 28, 28)
            } else {
                Color32::from_rgb(24, 68, 42)
            };
            banner(ui, fill, |ui| {
                ui.label(text);
                if ui.button("Dismiss").clicked() {
                    self.message = None;
                }
            });
        }
        if let Some(text) = &self.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(text);
            });
        }
    }

    fn mod_list(&mut self, ui: &mut Ui) {
        if self.mods_dir.is_none() {
            ui.heading("Game folder not found");
            ui.label("Put this program in the FableExtMods folder, next to your game's EXE.");
            return;
        }
        if self.mods.is_empty() {
            ui.label("No mods yet. Use Install mod…, or drop a mod's .zip or folder here.");
            return;
        }
        let mut switch = None;
        let mut remove = None;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for m in &self.mods {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let mut on = m.state != ModState::Off;
                        // The name alone can repeat between mods; the ID cannot.
                        let label = if m.readable {
                            format!("{} ({})", m.name, m.mod_id)
                        } else {
                            m.mod_id.clone()
                        };
                        if ui
                            .add_enabled(m.readable, egui::Checkbox::new(&mut on, label))
                            .changed()
                        {
                            switch = Some((m.mod_id.clone(), m.name.clone(), on));
                        }
                        if m.readable {
                            ui.label(&m.version);
                            trust_badge(ui, m.trust_level);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let why_not = if m.managed {
                                self.change_blocked()
                            } else {
                                Some(
                                    "This app did not install this mod. Remove it in your mod \
                                     manager, or delete its folder if you copied it by hand.",
                                )
                            };
                            let button = egui::Button::new(format!("Remove {}", m.mod_id));
                            let response = ui.add_enabled(why_not.is_none(), button);
                            if let Some(why) = why_not {
                                response.on_disabled_hover_text(why);
                            } else if response.clicked() {
                                remove = Some((m.mod_id.clone(), m.name.clone()));
                            }
                        });
                    });
                    ui.horizontal_wrapped(|ui| {
                        state_line(ui, &m.state);
                        if m.readable && !m.managed {
                            ui.weak("Not installed by this app, so it can only be switched here.");
                        }
                    });
                });
            }
        });
        if let Some((id, name, on)) = switch {
            self.switch(&id, &name, on);
        }
        if remove.is_some() {
            self.pending_remove = remove;
        }
    }

    fn switch(&mut self, id: &str, name: &str, on: bool) {
        let Some(dir) = &self.mods_dir else { return };
        match set_mod_enabled(dir, id, on) {
            Ok(result) => {
                let mut text = format!(
                    "{name} is {} from the next game start.",
                    if on { "on" } else { "off" }
                );
                if !result.dependents.is_empty() {
                    text.push_str(&format!(
                        " These mods need it and will not load: {}.",
                        result.dependents.join(", ")
                    ));
                }
                self.message = Some((false, text));
                self.reload_list();
            }
            Err(e) => self.fail(e),
        }
    }

    fn install_dialog(&mut self, ctx: &egui::Context) {
        let Some(pending) = &self.pending_install else {
            return;
        };
        let mods = pending.staged.mods();
        let foreign: Vec<&str> = mods
            .iter()
            .filter(|m| m.existing.as_ref().is_some_and(|e| !e.managed))
            .map(|m| m.manifest.name.as_str())
            .collect();
        let mut answer = None;
        dialog("Install this mod?", ctx, |ui| {
            ui.label(format!("From {}", file_name(pending.staged.source())));
            ui.separator();
            for m in mods {
                let mf = &m.manifest;
                ui.label(RichText::new(format!("{} ({})", mf.name, mf.mod_id)).strong());
                ui.horizontal(|ui| {
                    ui.label(match &m.existing {
                        None => format!("Version {}", mf.version),
                        Some(e) => format!(
                            "Replaces version {} with {}",
                            e.version.as_deref().unwrap_or("unknown"),
                            mf.version
                        ),
                    });
                    trust_badge(ui, mf.trust_level());
                });
                if m.has_native_files {
                    ui.colored_label(
                        YELLOW,
                        "Contains native code (a DLL). It can do anything on your PC that the \
                         game can. Install it only if you trust where it came from.",
                    );
                }
            }
            ui.separator();
            if pending.problems.is_empty() {
                ui.colored_label(GREEN, "No conflicts or missing requirements found.");
            }
            for d in pending.problems.iter().take(8) {
                let color = if d.severity == Severity::Error {
                    RED
                } else {
                    YELLOW
                };
                ui.colored_label(color, problem_text(d.code.as_str(), &d.what));
            }
            if pending.problems.len() > 8 {
                ui.label(format!("And {} more.", pending.problems.len() - 8));
            }
            if !foreign.is_empty() {
                ui.colored_label(
                    RED,
                    format!(
                        "Already installed, but not by this app: {}. Update it in your mod \
                         manager, or delete its folder first if you copied it by hand.",
                        foreign.join(", ")
                    ),
                );
            }
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(foreign.is_empty(), egui::Button::new("Confirm install"))
                    .clicked()
                {
                    answer = Some(true);
                }
                if ui.button("Cancel install").clicked() {
                    answer = Some(false);
                }
            });
        });
        match answer {
            Some(true) => self.commit_install(),
            // Dropping it deletes the unpacked copy.
            Some(false) => self.pending_install = None,
            None => {}
        }
    }

    fn commit_install(&mut self) {
        let (Some(pending), Some(dir)) = (self.pending_install.take(), &self.mods_dir) else {
            return;
        };
        if self.platform.is_game_running(dir) {
            self.fail("Close the game before you install mods.".to_owned());
            return;
        }
        match pending.staged.commit(&|old| self.platform.recycle(old)) {
            Ok(mods) => {
                let names: Vec<String> = mods
                    .iter()
                    .map(|m| format!("{} {}", m.manifest.name, m.manifest.version))
                    .collect();
                self.message = Some((false, format!("Installed {}.", names.join(", "))));
            }
            Err(e) => self.fail(e),
        }
        self.reload_list();
    }

    fn remove_dialog(&mut self, ctx: &egui::Context) {
        let Some((id, name)) = self.pending_remove.clone() else {
            return;
        };
        let mut answer = None;
        dialog("Remove this mod?", ctx, |ui| {
            ui.label(format!(
                "{name} moves to the Recycle Bin. Its settings are kept."
            ));
            ui.horizontal(|ui| {
                if ui.button("Confirm remove").clicked() {
                    answer = Some(true);
                }
                if ui.button("Cancel remove").clicked() {
                    answer = Some(false);
                }
            });
        });
        let Some(confirmed) = answer else { return };
        self.pending_remove = None;
        let Some(dir) = self.mods_dir.clone().filter(|_| confirmed) else {
            return;
        };
        if self.platform.is_game_running(&dir) {
            self.fail("Close the game before you remove mods.".to_owned());
            return;
        }
        match remove_mod(&dir, &id, &|path| self.platform.recycle(path)) {
            Ok(()) => self.message = Some((false, format!("{name} is in the Recycle Bin."))),
            Err(e) => self.fail(e),
        }
        self.reload_list();
    }

    fn doctor_dialog(&mut self, ctx: &egui::Context) {
        let Some(text) = &self.doctor_report else {
            return;
        };
        let mut close = false;
        dialog("Doctor report", ctx, |ui| {
            ScrollArea::both().max_height(360.0).show(ui, |ui| {
                ui.label(RichText::new(text).monospace());
            });
            ui.horizontal(|ui| {
                if ui.button("Copy report").clicked() {
                    ui.ctx().copy_text(text.clone());
                }
                close = ui.button("Close report").clicked();
            });
        });
        if close {
            self.doctor_report = None;
        }
    }
}

impl eframe::App for ModsApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.render(ui);
        // Keeps the outside-change check running while nobody touches the window. The spinner
        // already repaints while a job runs.
        ui.ctx().request_repaint_after(POLL_INTERVAL);
    }
}

fn stage(source: &Path, mods_dir: &Path) -> Result<(StagedInstall, Vec<Diagnostic>), String> {
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if source.is_file() && matches!(ext.as_str(), "7z" | "rar") {
        return Err(format!(
            "FableExt cannot open .{ext} files. Unpack it first, then use Install folder…."
        ));
    }
    let staged = InstallPlan::read(source, mods_dir)?.stage()?;
    let problems = staged.preview();
    Ok((staged, problems))
}

/// Times that change when a mod is added, removed or switched, or the load order is written.
fn fingerprint(mods_dir: &Path) -> Vec<Option<SystemTime>> {
    ["", "_config/disabled_mods.toml", "fablex_load_order.json"]
        .iter()
        .map(|rel| {
            std::fs::metadata(mods_dir.join(rel))
                .and_then(|m| m.modified())
                .ok()
        })
        .collect()
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn banner(ui: &mut Ui, fill: Color32, add: impl FnOnce(&mut Ui)) {
    egui::Frame::group(ui.style()).fill(fill).show(ui, |ui| {
        ui.visuals_mut().override_text_color = Some(Color32::WHITE);
        ui.horizontal_wrapped(add);
    });
    ui.add_space(4.0);
}

/// A modal: the rest of the window cannot be used until it is answered.
fn dialog(title: &str, ctx: &egui::Context, add: impl FnOnce(&mut Ui)) {
    egui::Modal::new(egui::Id::unique(title)).show(ctx, |ui| {
        ui.set_max_width(620.0);
        ui.heading(title);
        ui.add_space(4.0);
        add(ui);
    });
}

/// The code's plain-words title from `fablex explain`, then the details.
fn problem_text(code: &str, details: &str) -> String {
    match codes::lookup(code) {
        Some(help) => format!("{}: {details} ({code})", help.title),
        None => format!("{details} ({code})"),
    }
}

fn trust_badge(ui: &mut Ui, trust: ModTrustLevel) {
    let color = match trust {
        ModTrustLevel::Native => RED,
        ModTrustLevel::GameMemoryAccess => YELLOW,
        ModTrustLevel::Sandboxed => GREEN,
    };
    ui.colored_label(color, format!("[{}]", trust.display_label()));
}

fn state_line(ui: &mut Ui, state: &ModState) {
    match state {
        ModState::On => ui.colored_label(GREEN, "On"),
        ModState::Off => ui.weak("Off"),
        ModState::OffInManager => ui.weak("Off in your mod manager"),
        ModState::NotInLoadOrder => ui.colored_label(
            YELLOW,
            "Does not load: fablex_load_order.json does not list it. Deploy again in your mod \
             manager, or delete that file if you no longer use one.",
        ),
        ModState::Blocked { code, reason } => ui.colored_label(
            RED,
            format!("Does not load. {}", problem_text(code, reason)),
        ),
    };
}
