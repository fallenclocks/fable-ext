---
title: Pause menu integration (plan)
description: How the mod settings menu will get an entry in Fable's own pause menu, what has to be found in the game first, and the overlay fallback used until then.
---

Skyrim's MCM puts "Mod Configuration" inside the game's own system menu, and that is what players expect from a settings framework. FableExt's [settings menu](/reference/settings-menu/) is built so the same thing can be added for Fable without changing the menu or any mod. This page is the plan.

## Status

| Part | State |
| :--- | :--- |
| Settings menu (overlay window, F10) | Built (`fablex-settings-menu`) |
| `PauseMenuAdapter` interface and attach logic | Built, covered by tests with a fake adapter |
| Overlay hint while the pause menu is open | Built; needs the pause menu's open/close events |
| Fable adapter (native entry) | **Blocked until Early Access (Feb 18 2027)**: needs the game's menu functions |

## The seam

`fablex-settings-menu` never touches game memory. A game-specific adapter does, behind this trait (`crates/fablex-settings-menu/src/pause_menu.rs`):

```rust
pub trait PauseMenuAdapter: Send + Sync {
    fn name(&self) -> &str;
    /// Every hook it needs resolved for the running game build.
    fn is_available(&self) -> bool;
    /// Add the entry; call `on_select` when the player picks it.
    fn install(&self, entry: &PauseMenuEntry, on_select: PauseMenuSelect) -> Result<(), PauseMenuError>;
    fn uninstall(&self);
    /// Native menu ids that mean "pause menu" in menu events.
    fn pause_menu_ids(&self) -> Vec<String> { Vec::new() }
}
```

At boot the runtime passes the adapter (none today) to `fablex_settings_menu::install`. With `[settings_menu] pause_menu = "auto"` (the default):

1. If an adapter is present and `is_available()`, the menu calls `install` with the entry "Mod Settings" (and the hotkey as a hint). Picking it opens the settings window.
2. If there is no adapter, it is not available on this build, or `install` fails, the menu falls back to the **overlay hint**: while the pause menu is open, a small line ("Mod Settings: press F10") is drawn over it.
3. Either way, when the pause menu closes the settings window closes too (`close_with_pause_menu`), and the hotkey always works.

Because availability is checked per build, a game patch that moves the menu code degrades to the hint instead of breaking: the same "move forward, don't chase" rule as the rest of the address library.

## What has to be found on Early Access day

All of these are recorded as address-library ids with signature fallbacks, like every other hook. Recon mode and the [Day-1 recon playbook](/architecture/day1-recon-playbook/) are the tools.

1. **Which UI technology the pause menu uses.** This decides the approach. If menus are data-driven (a layout or script file listing entries), the entry can be added through the asset layer and the hook only has to route the selection. If entries are built in code, we hook the builder.
2. **Pause menu open and close.** A function or state change that fires when the pause menu appears and goes away. This alone enables the overlay hint and close-with-pause; it is the first thing to ship.
3. **Entry list construction.** The function that fills the pause menu's list (Resume, Options, Quit, ...). The adapter appends one entry after the game builds the list, using the game's own entry type so it looks native.
4. **Selection dispatch.** Where a chosen entry's action is run. The adapter recognises its own entry and calls `on_select` instead of letting the game handle it; every other entry passes through untouched.
5. **Text.** How the menu gets its label strings (string table id or literal), so "Mod Settings" can be shown, and localised later.
6. **Input hand-off.** While the overlay window is open over a paused game, the game must not also act on clicks and keys. The overlay already takes keyboard, mouse and gamepad while an interactive window is open; on day one we verify that the game's menu does not react underneath, and whether gamepad navigation needs extra gating.

## Optional later step: native-looking pages

The first adapter only adds an entry that opens the overlay window. Drawing the settings themselves with the game's own widgets (as MCM does with Skyrim's UI) needs much more of the game's UI code mapped, and would be a separate renderer behind the same `WidgetUi`-style seam. We only do this if players ask for it after launch; the overlay window keeps working either way.

## Testing before release

There is no Fable build to test against until Early Access. Until then:

- Unit tests drive the menu with a headless widget recorder and a fake adapter (available, failing and absent cases), and feed fake pause menu open/close events.
- `[settings_menu] pause_menu_ids` lets the overlay hint be exercised on the rehearsal game by naming any menu id that its menu events report.
- On Early Access day the order is: open/close events (hint works), then entry construction and selection (native entry), each gated by `is_available()` so a partial mapping is safe to ship.
