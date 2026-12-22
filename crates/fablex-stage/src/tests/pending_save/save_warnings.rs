//! `#393`: a save warning that the overlay did not draw reaches the player at the next start.
use super::*;
use crate::player_message::take_waiting;

fn pause_saves(f: &Fixture) {
    assert!(notify_game_loaded(&f.saves.join("missing.sav")).is_err());
    for _ in 0..3 {
        assert!(notify_game_saving(&f.b).is_err());
    }
    let paused = runtime::notice_history()
        .into_iter()
        .filter(|n| n.message.contains("not being saved"))
        .count();
    assert_eq!(paused, 1, "one notice for each pause");
}

fn draw_overlay() {
    let mut ctx = fablex_bridge_api::UiDrawContext {
        frame_index: 1,
        viewport_width: 1920,
        viewport_height: 1080,
        hdr_active: false,
        commands: Vec::new(),
    };
    runtime::lock_runtime()
        .as_ref()
        .unwrap()
        .bridge
        .overlay_ui()
        .render_frame(&mut ctx);
    assert!(
        ctx.commands.iter().any(|c| c.contains("not being saved")),
        "{:?} {:?}",
        ctx.commands,
        runtime::notice_history()
    );
}

fn restart(f: &Fixture) -> Vec<String> {
    // Enough frames for the boot-loop guard to count this as a good start.
    for _ in 0..crate::boot_state::BOOT_HEALTHY_FRAMES {
        tick();
    }
    shutdown_runtime();
    let _ = take_waiting();
    bootstrap_runtime_with_dir(Some(&f.mods)).unwrap();
    assert_running_core(f.core);
    take_waiting()
}

pub(super) fn the_next_start_shows_what_the_overlay_did_not(f: Fixture) {
    // The overlay is on and draws the warning.
    pause_saves(&f);
    draw_overlay();
    tick();
    assert_eq!(restart(&f), [""; 0]);

    // It is on, but the game closes before it draws.
    pause_saves(&f);
    tick();
    let messages = restart(&f);
    assert!(messages[0].contains("not being saved"), "{messages:?}");
    assert_eq!(restart(&f), [""; 0], "shown once");

    // The player turned it off.
    let config = f.mods.join("_config/fablex.toml");
    let on = fs::read_to_string(&config).unwrap();
    fs::write(&config, format!("{on}[ui]\noverlay_enabled = false\n")).unwrap();
    assert_eq!(restart(&f), [""; 0]);
    pause_saves(&f);
    tick();
    let messages = restart(&f);
    assert_eq!(messages.len(), 1);
    assert!(messages[0].contains("not being saved"), "{messages:?}");
    shutdown_runtime();
    let log = fs::read_to_string(f.mods.join("_runtime/logs/fablex.jsonl")).unwrap();
    assert!(log.contains("Not shown in an earlier session"), "{log}");
}
