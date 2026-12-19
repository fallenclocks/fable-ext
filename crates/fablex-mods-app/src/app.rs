//! Core `egui` / `eframe` application state and UI for `FableExt Mods.exe` (`#287`).
//!
//! All install, switch, remove, and lock logic lives in [`fablex_install`]; all doctor and
//! FX-code explanations come directly from [`fablex_cli`].

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{Color32, RichText, ScrollArea, Ui};
use fablex_cli::codes;
use fablex_cli::commands::doctor::{format_report_text, run_doctor, DoctorOptions, Status};
use fablex_cli::ModManager;
use fablex_install::{
    commit_install, list_mods, prepare_install, remove_mod, set_mod_enabled, ArchiveLimits,
    CommitOptions, InstallOutcome, InstallPlan, ModListEntry, ModListReport, ModLoadState,
    PlannedPayload,
};
use fablex_scene::{ModTrustLevel, Severity};

use crate::win_shell;

/// Abstraction over native shell pickers and folder/file openers so `egui_kittest` tests can
/// drive every workflow deterministically without opening OS modal dialogs.
pub trait AppPlatform: std::fmt::Debug {
    /// Opens a file picker for a mod `.zip` archive or `fablex-ids.json`.
    fn pick_mod_archive(&mut self) -> Option<PathBuf>;
    /// Opens a folder picker for an unpacked mod folder.
    fn pick_mod_folder(&mut self) -> Option<PathBuf>;
    /// Opens a local folder or log file in Explorer / default viewer.
    fn open_local_path(&mut self, path: &Path) -> Result<(), String>;
}

/// Production Windows shell implementation backed by Win32 COM dialogs and `ShellExecuteW`.
#[derive(Debug, Default)]
pub struct WinShellPlatform;

impl AppPlatform for WinShellPlatform {
    fn pick_mod_archive(&mut self) -> Option<PathBuf> {
        win_shell::pick_mod_archive()
    }

    fn pick_mod_folder(&mut self) -> Option<PathBuf> {
        win_shell::pick_mod_folder()
    }

    fn open_local_path(&mut self, path: &Path) -> Result<(), String> {
        win_shell::open_local_path(path)
    }
}

/// Complete state of the `FableExt Mods` window.
#[derive(Debug)]
pub struct ModsApp {
    game_dir: Option<PathBuf>,
    mods_dir: Option<PathBuf>,
    report: Option<ModListReport>,
    fablex_version: String,
    id_table_status: String,
    pending_sources: VecDeque<PathBuf>,
    active_install_plan: Option<InstallPlan>,
    pending_remove: Option<(String, String)>,
    doctor_report_text: Option<String>,
    status_banner: Option<(bool, String)>,
    last_refresh: Instant,
    auto_refresh_enabled: bool,
    platform: Box<dyn AppPlatform>,
}

impl ModsApp {
    /// Builds a new [`ModsApp`] using the resolved `game_dir`, optional queued initial install
    /// paths (e.g. dropped onto `FableExt Mods.exe`), and platform backend.
    #[must_use]
    pub fn new(
        game_dir: Option<PathBuf>,
        initial_install_paths: Vec<PathBuf>,
        platform: Box<dyn AppPlatform>,
    ) -> Self {
        let mods_dir = game_dir.as_ref().map(|g| {
            if g.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("FableExtMods"))
            {
                g.clone()
            } else {
                g.join("FableExtMods")
            }
        });
        let mut app = Self {
            game_dir,
            mods_dir,
            report: None,
            fablex_version: fablex_cli::CLI_VERSION.to_owned(),
            id_table_status: "Checking...".to_owned(),
            pending_sources: VecDeque::from(initial_install_paths),
            active_install_plan: None,
            pending_remove: None,
            doctor_report_text: None,
            status_banner: None,
            last_refresh: Instant::now(),
            auto_refresh_enabled: true,
            platform,
        };
        app.refresh_all();
        app.advance_install_queue();
        app
    }

    /// Disables periodic background polling (used in headless `egui_kittest` tests so
    /// `Harness::run()` settles immediately without infinite repaint loops).
    pub fn set_auto_refresh(&mut self, enabled: bool) {
        self.auto_refresh_enabled = enabled;
    }

    /// Current `FableExtMods` path, if detected.
    #[must_use]
    pub fn mods_dir(&self) -> Option<&Path> {
        self.mods_dir.as_deref()
    }

    /// Latest mod list report, if loaded.
    #[must_use]
    pub fn report(&self) -> Option<&ModListReport> {
        self.report.as_ref()
    }

    /// Refreshes installed mod inventory, running-game lock state, and ID-table status.
    pub fn refresh_all(&mut self) {
        self.last_refresh = Instant::now();
        let Some(ref mods_dir) = self.mods_dir else {
            self.report = None;
            self.id_table_status = "Game folder not found".to_owned();
            return;
        };

        match list_mods(mods_dir) {
            Ok(rep) => self.report = Some(rep),
            Err(err) => {
                self.status_banner = Some((true, format!("Could not read mods: {err}")));
            }
        }

        self.refresh_id_table_status();
    }

    fn refresh_id_table_status(&mut self) {
        let Some(ref game_dir) = self.game_dir else {
            self.id_table_status = "Game folder not found".to_owned();
            return;
        };
        let doc = run_doctor(&DoctorOptions {
            game_dir: Some(game_dir.clone()),
            mods_dir: self.mods_dir.clone(),
            exe: None,
            mod_manager: Some(ModManager::Auto),
            no_hash: true,
            reset_asset_strikes: false,
        });
        if let Some(check) = doc.checks.iter().find(|c| c.id == "id_table") {
            let tag = match check.status {
                Status::Ok => "OK",
                Status::Warn => "Warning",
                Status::Fail => "Mismatch",
                Status::Info => "Info",
            };
            self.id_table_status = format!("{tag}: {}", check.title);
        } else {
            self.id_table_status = "Unknown".to_owned();
        }
    }

    /// Queues a local `.zip` or folder path for staged preview and user confirmation.
    pub fn queue_install_path(&mut self, path: PathBuf) {
        self.pending_sources.push_back(path);
        if self.active_install_plan.is_none() {
            self.advance_install_queue();
        }
    }

    fn advance_install_queue(&mut self) {
        let Some(ref mods_dir) = self.mods_dir else {
            self.pending_sources.clear();
            return;
        };
        while self.active_install_plan.is_none() {
            let Some(next) = self.pending_sources.pop_front() else {
                break;
            };
            match prepare_install(mods_dir, &next, &ArchiveLimits::default()) {
                Ok(plan) => {
                    self.active_install_plan = Some(plan);
                }
                Err(err) => {
                    self.status_banner = Some((true, err.to_string()));
                }
            }
        }
    }

    fn is_game_running(&self) -> bool {
        self.report.as_ref().is_some_and(|r| r.game_running)
    }

    /// Renders the complete UI inside `ui` (called by both [`eframe::App::ui`] and
    /// `egui_kittest::Harness`).
    pub fn render(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();

        if self.auto_refresh_enabled && self.last_refresh.elapsed() >= Duration::from_secs(2) {
            self.refresh_all();
            ctx.request_repaint_after(Duration::from_secs(2));
        }

        // Accept drag-and-drop archives or folders onto the window.
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            if self.is_game_running() {
                self.status_banner = Some((
                    true,
                    "Close the game before installing dropped archives or folders.".to_owned(),
                ));
            } else {
                for p in dropped {
                    self.pending_sources.push_back(p);
                }
                if self.active_install_plan.is_none() {
                    self.advance_install_queue();
                }
            }
        }

        let game_running = self.is_game_running();
        let has_mods_dir = self.mods_dir.is_some();

        // Top toolbar
        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.heading("FableExt Mods");
                ui.separator();

                let install_btn = ui
                    .add_enabled(
                        has_mods_dir && !game_running,
                        egui::Button::new("Install mod…"),
                    )
                    .on_disabled_hover_text(if game_running {
                        "Close the game before installing mods."
                    } else {
                        "Game folder not detected."
                    });
                if install_btn.clicked() {
                    if let Some(path) = self.platform.pick_mod_archive() {
                        self.queue_install_path(path);
                    }
                }

                let folder_btn = ui
                    .add_enabled(
                        has_mods_dir && !game_running,
                        egui::Button::new("Install folder…"),
                    )
                    .on_disabled_hover_text(if game_running {
                        "Close the game before installing mods."
                    } else {
                        "Game folder not detected."
                    });
                if folder_btn.clicked() {
                    if let Some(path) = self.platform.pick_mod_folder() {
                        self.queue_install_path(path);
                    }
                }

                if ui
                    .add_enabled(has_mods_dir, egui::Button::new("Open mods folder"))
                    .clicked()
                {
                    if let Some(ref dir) = self.mods_dir {
                        if let Err(err) = self.platform.open_local_path(dir) {
                            self.status_banner = Some((true, err));
                        }
                    }
                }

                if ui.button("Run doctor").clicked() {
                    let doc = run_doctor(&DoctorOptions {
                        game_dir: self.game_dir.clone(),
                        mods_dir: self.mods_dir.clone(),
                        exe: None,
                        mod_manager: Some(ModManager::Auto),
                        no_hash: false,
                        reset_asset_strikes: false,
                    });
                    self.doctor_report_text = Some(format_report_text(&doc));
                }

                if ui
                    .add_enabled(has_mods_dir, egui::Button::new("Open log"))
                    .clicked()
                {
                    if let Some(ref dir) = self.mods_dir {
                        let log_path = dir.join("_runtime").join("logs").join("fablex.jsonl");
                        if let Err(err) = self.platform.open_local_path(&log_path) {
                            self.status_banner = Some((true, err));
                        }
                    }
                }

                if ui.button("Refresh").clicked() {
                    self.refresh_all();
                }
            });
            ui.add_space(4.0);
        });

        // Bottom status bar
        egui::Panel::bottom("status_bar").show(ui, |ui| {
            ui.add_space(3.0);
            ui.horizontal_wrapped(|ui| {
                let folder_str = self
                    .game_dir
                    .as_deref()
                    .map_or_else(|| "(not found)".to_owned(), |p| p.display().to_string());
                ui.label(format!("Game folder: {folder_str}"));
                ui.separator();
                ui.label(format!("FableExt: {}", self.fablex_version));
                ui.separator();
                ui.label(format!("ID table: {}", self.id_table_status));
            });
            ui.add_space(3.0);
        });

        // Main panel: banners + mod list
        egui::CentralPanel::default().show(ui, |ui| {
            if game_running {
                egui::Frame::group(ui.style())
                    .fill(Color32::from_rgb(78, 56, 16))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(
                                "The game is running. You can still switch mods on or off (changes apply on the next start), but Install and Remove are disabled until the game closes.",
                            )
                            .strong()
                            .color(Color32::from_rgb(255, 232, 170)),
                        );
                    });
                ui.add_space(6.0);
            }

            if let Some((is_err, msg)) = self.status_banner.clone() {
                let fill = if is_err {
                    Color32::from_rgb(92, 28, 28)
                } else {
                    Color32::from_rgb(24, 68, 42)
                };
                egui::Frame::group(ui.style()).fill(fill).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&msg).color(Color32::WHITE));
                        if ui.button("Dismiss").clicked() {
                            self.status_banner = None;
                        }
                    });
                });
                ui.add_space(6.0);
            }

            if !has_mods_dir {
                ui.heading("Game folder not found");
                ui.label(
                    "Place FableExt Mods.exe inside your game's FableExtMods folder, or pass --game-dir <path>.",
                );
                return;
            }

            if let Some(ref rep) = self.report {
                if let Some(ref warn) = rep.state_warning {
                    ui.colored_label(Color32::YELLOW, format!("Warning: {warn}"));
                    ui.add_space(4.0);
                }
            }

            let mods_snapshot: Vec<ModListEntry> = self
                .report
                .as_ref()
                .map(|r| r.mods.clone())
                .unwrap_or_default();

            if mods_snapshot.is_empty() {
                ui.add_space(12.0);
                ui.label(
                    "No mods installed yet. Click \"Install mod…\" or drag a mod .zip or folder onto this window.",
                );
            } else {
                let mut toggle_action: Option<(String, bool)> = None;
                let mut remove_request: Option<(String, String)> = None;

                ScrollArea::vertical().show(ui, |ui| {
                    for entry in &mods_snapshot {
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let mut enabled = !entry.player_off;
                                let switch_label =
                                    format!("{} ({})", entry.name, entry.mod_id);
                                if ui.checkbox(&mut enabled, switch_label).changed() {
                                    toggle_action = Some((entry.mod_id.clone(), enabled));
                                }

                                if !entry.version.is_empty() {
                                    ui.label(format!("v{}", entry.version));
                                }

                                render_trust_badge(ui, entry.trust_level);

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let can_remove =
                                            !game_running && entry.managed_by_installer;
                                        let remove_label = format!("Remove {}", entry.mod_id);
                                        let hover = if game_running {
                                            "Close the game before removing mods."
                                        } else if !entry.managed_by_installer {
                                            "This mod was copied by hand or deployed by a mod manager (no .fablex-install.json). Switch it on/off here, or remove it where you installed it."
                                        } else {
                                            "Move this mod folder to the Recycle Bin (keeps settings)."
                                        };
                                        if ui
                                            .add_enabled(can_remove, egui::Button::new(remove_label))
                                            .on_disabled_hover_text(hover)
                                            .on_hover_text(hover)
                                            .clicked()
                                        {
                                            remove_request =
                                                Some((entry.mod_id.clone(), entry.name.clone()));
                                        }
                                    },
                                );
                            });

                            // Secondary line: state / unloaded reason / unmanaged note.
                            ui.horizontal_wrapped(|ui| {
                                render_state_line(ui, entry);
                                if !entry.managed_by_installer {
                                    ui.separator();
                                    ui.weak(
                                        "External / manual install — can switch on/off, cannot remove or replace here",
                                    );
                                }
                            });
                        });
                        ui.add_space(4.0);
                    }
                });

                if let Some((mod_id, new_enabled)) = toggle_action {
                    if let Some(ref mods_dir) = self.mods_dir {
                        match set_mod_enabled(mods_dir, &mod_id, new_enabled) {
                            Ok(_) => {
                                let verb = if new_enabled { "ON" } else { "OFF" };
                                self.status_banner = Some((
                                    false,
                                    format!("Switched '{mod_id}' {verb} (applies on next game start)."),
                                ));
                                self.refresh_all();
                            }
                            Err(err) => {
                                self.status_banner = Some((true, err.to_string()));
                            }
                        }
                    }
                }

                if let Some(req) = remove_request {
                    self.pending_remove = Some(req);
                }
            }
        });

        self.render_install_confirm_modal(&ctx);
        self.render_remove_confirm_modal(&ctx);
        self.render_doctor_modal(&ctx);
    }

    fn render_install_confirm_modal(&mut self, ctx: &egui::Context) {
        if self.active_install_plan.is_none() {
            return;
        }
        let mut do_confirm = false;
        let mut do_cancel = false;

        egui::Window::new("Install this mod?")
            .collapsible(false)
            .resizable(true)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                let Some(ref plan) = self.active_install_plan else {
                    return;
                };
                ui.label(format!("Source: {}", plan.source_path().display()));
                ui.separator();

                let mut blocked_unmanaged = false;
                match &plan.payload {
                    PlannedPayload::IdTable(id) => {
                        ui.label(format!(
                            "Address-library ID table ({}) v{}: {} IDs, {} known build(s)",
                            id.game, id.table_version, id.id_count, id.build_count
                        ));
                        ui.label(format!("Installs to: {}", id.target_file.display()));
                    }
                    PlannedPayload::Mods { mods, check_report } => {
                        for item in mods {
                            let ver_line = match (&item.existing_version, item.already_installed) {
                                (Some(old), _) => {
                                    format!("Update: v{old} -> v{}", item.manifest.version)
                                }
                                (None, true) => {
                                    format!("Replace existing folder -> v{}", item.manifest.version)
                                }
                                (None, false) => format!("Version: v{}", item.manifest.version),
                            };
                            ui.label(
                                RichText::new(format!(
                                    "{} ({})",
                                    item.manifest.name, item.manifest.mod_id
                                ))
                                .strong(),
                            );
                            ui.label(ver_line);
                            ui.horizontal(|ui| {
                                ui.label("Trust:");
                                render_trust_badge(ui, item.trust_level);
                            });
                            if item.has_native_files {
                                ui.colored_label(
                                    Color32::from_rgb(255, 190, 110),
                                    "Warning: contains native code (plugins/). Native DLLs run with the same OS access as the game.",
                                );
                            }
                            if item.already_installed && !item.existing_has_marker {
                                blocked_unmanaged = true;
                                ui.colored_label(
                                    Color32::from_rgb(255, 130, 130),
                                    "Cannot replace: the existing folder was not installed by FableExt's built-in installer (no .fablex-install.json). Manage it where you installed it, or remove it first.",
                                );
                            }
                            ui.add_space(4.0);
                        }

                        ui.separator();
                        let errs = check_report.summary.errors;
                        let warns = check_report.summary.warnings;
                        if errs == 0 && warns == 0 {
                            ui.colored_label(
                                Color32::from_rgb(120, 220, 140),
                                "Check: OK — no conflicts or missing requirements.",
                            );
                        } else {
                            ui.colored_label(
                                Color32::from_rgb(255, 200, 110),
                                format!("Check: {errs} problem(s), {warns} warning(s):"),
                            );
                            for d in check_report
                                .diagnostics
                                .iter()
                                .filter(|d| d.severity != Severity::Info)
                                .take(8)
                            {
                                let code = d.code.as_str();
                                let title = codes::lookup(code).map_or("", |h| h.title);
                                ui.label(format!("• {code}: {title} — {}", d.what));
                            }
                        }
                    }
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!blocked_unmanaged, egui::Button::new("Confirm install"))
                        .clicked()
                    {
                        do_confirm = true;
                    }
                    if ui.button("Cancel install").clicked() {
                        do_cancel = true;
                    }
                });
            });

        if do_cancel {
            self.active_install_plan = None;
            self.advance_install_queue();
        } else if do_confirm {
            if let Some(plan) = self.active_install_plan.take() {
                match commit_install(plan, CommitOptions::default()) {
                    Ok(InstallOutcome::Mods(recs)) => {
                        let summary: Vec<String> = recs
                            .iter()
                            .map(|r| match &r.replaced_version {
                                Some(old) => {
                                    format!("{} updated v{old} -> v{}", r.name, r.version)
                                }
                                None => format!("{} v{} installed", r.name, r.version),
                            })
                            .collect();
                        self.status_banner = Some((false, summary.join("; ")));
                    }
                    Ok(InstallOutcome::IdTable {
                        table_version,
                        id_count,
                        ..
                    }) => {
                        self.status_banner = Some((
                            false,
                            format!("Installed ID table v{table_version} ({id_count} IDs)."),
                        ));
                    }
                    Err(err) => {
                        self.status_banner = Some((true, err.to_string()));
                    }
                }
                self.refresh_all();
                self.advance_install_queue();
            }
        }
    }

    fn render_remove_confirm_modal(&mut self, ctx: &egui::Context) {
        let Some((mod_id, name)) = self.pending_remove.clone() else {
            return;
        };
        let mut do_confirm = false;
        let mut do_cancel = false;

        egui::Window::new("Confirm removal")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(format!(
                    "Move '{name}' ({mod_id}) to the Recycle Bin?\nYour mod settings in _config/{mod_id}.toml will be kept."
                ));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Confirm remove").clicked() {
                        do_confirm = true;
                    }
                    if ui.button("Cancel remove").clicked() {
                        do_cancel = true;
                    }
                });
            });

        if do_cancel {
            self.pending_remove = None;
        } else if do_confirm {
            self.pending_remove = None;
            if let Some(ref mods_dir) = self.mods_dir {
                match remove_mod(mods_dir, &mod_id, false) {
                    Ok(_) => {
                        self.status_banner = Some((
                            false,
                            format!(
                                "Moved '{mod_id}' to the Recycle Bin (settings in _config/{mod_id}.toml kept)."
                            ),
                        ));
                        self.refresh_all();
                    }
                    Err(err) => {
                        self.status_banner = Some((true, err.to_string()));
                    }
                }
            }
        }
    }

    fn render_doctor_modal(&mut self, ctx: &egui::Context) {
        let Some(text) = self.doctor_report_text.clone() else {
            return;
        };
        let mut close = false;
        egui::Window::new("FableExt Doctor Report")
            .collapsible(false)
            .resizable(true)
            .default_size([640.0, 420.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ScrollArea::both().max_height(340.0).show(ui, |ui| {
                    ui.label(RichText::new(&text).monospace());
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Copy report").clicked() {
                        ui.ctx().copy_text(text.clone());
                        self.status_banner =
                            Some((false, "Copied doctor report to clipboard.".to_owned()));
                    }
                    if ui.button("Close doctor").clicked() {
                        close = true;
                    }
                });
            });
        if close {
            self.doctor_report_text = None;
        }
    }
}

fn render_trust_badge(ui: &mut Ui, trust: ModTrustLevel) {
    let (text, color) = match trust {
        ModTrustLevel::Native => ("Native", Color32::from_rgb(245, 145, 95)),
        ModTrustLevel::GameMemoryAccess => ("Game memory", Color32::from_rgb(235, 205, 110)),
        ModTrustLevel::Sandboxed => ("Sandboxed", Color32::from_rgb(130, 210, 150)),
    };
    ui.colored_label(color, format!("[{text}]"));
}

fn render_state_line(ui: &mut Ui, entry: &ModListEntry) {
    match &entry.state {
        ModLoadState::On => {
            ui.colored_label(Color32::from_rgb(130, 210, 150), "On");
        }
        ModLoadState::OffByPlayer => {
            ui.weak("Off (switched off by you — FX-I011)");
        }
        ModLoadState::OffInManager => {
            ui.weak("Off (disabled in mod manager)");
        }
        ModLoadState::OmittedFromLoadOrder => {
            ui.colored_label(
                Color32::from_rgb(235, 205, 110),
                "Not loaded: omitted by fablex_load_order.json",
            );
        }
        ModLoadState::NotLoaded { code, summary, .. } => {
            let plain = codes::lookup(code).map_or("", |h| h.title);
            let msg = if plain.is_empty() {
                format!("Not loaded ({code}): {summary}")
            } else {
                format!("Not loaded ({code}): {plain} — {summary}")
            };
            ui.colored_label(Color32::from_rgb(255, 130, 130), msg);
        }
    }
}

impl eframe::App for ModsApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.render(ui);
    }
}
