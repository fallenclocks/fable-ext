//! `FableExt Mods.exe` desktop entrypoint (`#287`).
//!
//! Uses `eframe` with `wgpu` on the DirectX 12 backend (matching Fable's own DX12 requirement
//! and Microsoft WARP on Windows CI runners), zero bundled fonts (loads Windows Segoe UI), and
//! zero network/HTTP/TLS dependencies.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> eframe::Result {
    use std::path::PathBuf;

    use fablex_cli::commands::doctor::resolve_game_dir;
    use fablex_mods_app::{install_windows_fonts, ModsApp, SingleInstanceGuard, WinShellPlatform};

    let mut explicit_game_dir: Option<PathBuf> = None;
    let mut initial_paths: Vec<PathBuf> = Vec::new();
    let mut allow_multiple_instances = false;

    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let s = arg.to_string_lossy();
        if s == "--game-dir" {
            if let Some(val) = args.next() {
                explicit_game_dir = Some(PathBuf::from(val));
            }
        } else if let Some(rest) = s.strip_prefix("--game-dir=") {
            explicit_game_dir = Some(PathBuf::from(rest));
        } else if s == "--allow-multiple-instances" {
            allow_multiple_instances = true;
        } else if !s.starts_with('-') {
            initial_paths.push(PathBuf::from(arg));
        }
    }

    let _single_instance = if allow_multiple_instances {
        None
    } else {
        match SingleInstanceGuard::try_acquire() {
            Some(guard) => Some(guard),
            None => return Ok(()),
        }
    };

    let game_dir = resolve_game_dir(explicit_game_dir.as_deref());

    let mut wgpu_options = eframe::egui_wgpu::WgpuConfiguration::default();
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(ref mut create_new) = wgpu_options.wgpu_setup {
        create_new.instance_descriptor.backends = wgpu::Backends::DX12;
        create_new.power_preference = wgpu::PowerPreference::LowPower;
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("FableExt Mods")
            .with_inner_size([860.0, 560.0])
            .with_min_inner_size([640.0, 400.0])
            .with_drag_and_drop(true),
        wgpu_options,
        ..Default::default()
    };

    eframe::run_native(
        "FableExt Mods",
        options,
        Box::new(move |cc| {
            install_windows_fonts(&cc.egui_ctx);
            Ok(Box::new(ModsApp::new(
                game_dir,
                initial_paths,
                Box::new(WinShellPlatform),
            )))
        }),
    )
}

#[cfg(not(windows))]
fn main() {
    eprintln!("FableExt Mods is a Windows desktop application.");
}
