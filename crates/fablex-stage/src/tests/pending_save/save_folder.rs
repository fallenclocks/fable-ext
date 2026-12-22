//! `#391`: co-saves live in `FableExtMods/_saves`, never next to the game's saves.
use super::*;

/// What `mark` stored in the co-save that is loaded now.
fn slot_mark() -> serde_json::Value {
    active_script_host()
        .unwrap()
        .eval_json_in_mod("keeper", "probe", "return fablex.cosave.get('slot') or ''")
        .unwrap()
}

/// Test versions of FableExt wrote `<name>.fablex` next to the save.
pub(super) fn a_cosave_next_to_its_save_is_still_read(f: Fixture) {
    let save = f.saves.join("old.sav");
    fs::write(&save, b"saved with a test version").unwrap();
    mark("old place");
    let sidecar = notify_game_saved(&save).unwrap();
    let beside = f.saves.join("old.fablex");
    fs::rename(&sidecar, &beside).unwrap();
    let original = fs::read(&beside).unwrap();

    notify_game_loaded(&f.b).unwrap();
    notify_game_loaded(&save).unwrap();
    assert_eq!(slot_mark(), "old place");

    // The next save writes to the new place and leaves the old file alone.
    fs::write(&save, b"saved with this version").unwrap();
    mark("new place");
    assert_eq!(notify_game_saved(&save).unwrap(), sidecar);
    assert_eq!(fs::read(&beside).unwrap(), original);
    notify_game_loaded(&f.b).unwrap();
    notify_game_loaded(&save).unwrap();
    assert_eq!(slot_mark(), "new place");
}

/// A slot that is used again, or a mod manager that swaps the saves of its profiles, gives
/// two playthroughs the same file name.
pub(super) fn two_playthroughs_that_use_one_slot(f: Fixture) {
    let save = f.saves.join("slot1.sav");
    let first = "first playthrough";
    let second = "second playthrough";
    fs::write(&save, first).unwrap();
    mark("first");
    notify_game_saved(&save).unwrap();

    // The saves were swapped while the game was closed.
    fs::write(&save, second).unwrap();
    notify_game_loaded(&save).unwrap();
    mark("second");
    notify_game_saved(&save).unwrap();

    for (world, expected) in [(first, "first"), (second, "second")] {
        fs::write(&save, world).unwrap();
        notify_game_loaded(&save).unwrap();
        assert_eq!(slot_mark(), expected);
    }
}
