//! `FableExt Mods.exe`.
//!
//! Draws with wgpu on DirectX 12, which the game needs anyway, and falls back to Windows' own
//! software renderer. Uses the system fonts, and links no network code.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> eframe::Result {
    use std::path::PathBuf;

    use fablex_cli::commands::doctor::resolve_game_dir;
    use fablex_mods_app::app::ModsApp;
    use fablex_mods_app::win_shell::{install_windows_fonts, SingleInstanceGuard, WinShell};
    use fablex_mods_app::WINDOW_TITLE;

    let mut game_dir: Option<PathBuf> = None;
    let mut sources: Vec<PathBuf> = Vec::new();
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--game-dir" {
            game_dir = args.next().map(PathBuf::from);
        } else {
            // Files dropped onto the program. Made absolute: they are read later.
            sources.push(std::path::absolute(&arg).unwrap_or_else(|_| arg.into()));
        }
    }

    // A second start brings the open window to the front.
    let Some(_instance) = SingleInstanceGuard::try_acquire() else {
        return Ok(());
    };

    // The program ships in `<game>/FableExtMods/`.
    let beside_mods = || {
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?;
        dir.file_name()?
            .eq_ignore_ascii_case("FableExtMods")
            .then(|| dir.parent().map(PathBuf::from))?
    };
    let game_dir = match game_dir {
        Some(dir) => resolve_game_dir(Some(&dir)),
        None => beside_mods().or_else(|| resolve_game_dir(None)),
    };

    let mut wgpu_options = eframe::egui_wgpu::WgpuConfiguration::default();
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(ref mut create_new) = wgpu_options.wgpu_setup {
        create_new.instance_descriptor.backends = wgpu::Backends::DX12;
        create_new.power_preference = wgpu::PowerPreference::LowPower;
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(WINDOW_TITLE)
            .with_inner_size([860.0, 560.0])
            .with_min_inner_size([640.0, 400.0])
            .with_drag_and_drop(true),
        wgpu_options,
        ..Default::default()
    };

    eframe::run_native(
        WINDOW_TITLE,
        options,
        Box::new(move |cc| {
            install_windows_fonts(&cc.egui_ctx);
            Ok(Box::new(ModsApp::new(
                game_dir,
                sources,
                Box::new(WinShell),
            )))
        }),
    )
}

#[cfg(not(windows))]
fn main() {
    eprintln!("FableExt Mods is a Windows desktop application.");
}
