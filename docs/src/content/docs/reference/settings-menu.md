---
title: Mod settings menu
description: The optional in-game settings menu that turns each mod's config.ui.toml into a page, and how mods react to changes with fablex.config.on_change.
---

FableExt has an optional in-game **Mod Settings** menu, similar to Skyrim's MCM. Every installed mod with a [`config.ui.toml`](/reference/settings-schema/) gets a page with the toggles, sliders, drop-downs, text fields and key bindings that file describes. When a player changes a value, the mod is told right away and can apply it without a restart.

:::note[What exists today]
- The menu is an **overlay window**, opened with **F10**. It is part of the overlay, so it is not there with `[ui] overlay_enabled = false` in `fablex.toml`, and it draws through the same interactive window system as the [console](/reference/console/).
- An entry inside the game's **own pause menu** has to wait until the game is out, because it needs the game's menu functions in the address library. The plan and the interface it will use are in [Pause menu integration](/architecture/pause-menu-integration/). Until then, use the hotkey.
- Native (C ABI) plugins are not listed yet. The menu covers mods whose config is loaded by the script runtime. Native plugins read their values when they load, so a change made by hand applies on the next start.
:::

## For players

- Press **F10** in game to open or close the menu. **Escape** closes it too.
- Pick a mod on the left. Search matches mod names and setting names.
- Changes apply as soon as you let go of a slider, leave a text field (or press Enter), tick a box, or pick an option. There is no Save button.
- **Reset** next to a setting restores the mod's default. **Reset page to defaults** does the whole page.
- Settings marked **(restart)** are saved straight away but only take effect after you restart the game.
- To rebind a key, click the binding, then press the new key with any modifiers (Ctrl, Shift, Alt).
- If the key is already used by another mod's setting, the FableExt console (`Grave`), the object explorer (`F9`) or this menu (`F10`), the menu says who else uses it, and the binding shows **Also used by ...** until you pick a different key. Until then, the key triggers both actions.
- Your values are saved to `FableExtMods/_config/<mod_id>.toml`. Only values you changed are written, so when a mod update changes a default you have not touched, you get the new default. Under MO2 this file lands in the Overwrite folder.

### Options

[Fable Mod Manager](/mod-manager/setup/#change-the-in-game-menu) can change the key, controller buttons and size for you. By hand, in `FableExtMods/_config/fablex.toml`:

```toml
[settings_menu]
enabled = true            # false removes the menu entirely
hotkey = "F10"            # any chord, e.g. "Ctrl+M"; "" for no hotkey
pause_menu = "auto"       # "auto": native pause-menu entry when available, else a hint
                          # "overlay": always the hint; "off": hotkey only
close_with_pause_menu = true
```

If another window already uses the hotkey, the menu keeps working without one and the runtime log says so. A typo in this table is reported in the runtime log and the defaults are used.

## For mod authors

Ship a `config.ui.toml` next to `config.defaults.toml` ([format](/reference/settings-schema/)), and the page appears. `fablex check` validates both files.

Values the menu writes go through the same path as `fablex.config.set`:

- `fablex.config.get` and `fablex.config.set` accept dotted keys (`"cheats.damage_multiplier"`), matching the `key` fields in `config.ui.toml`.
- For a key declared in `config.ui.toml`, `set` checks the type and clamps numbers to `min`/`max` (snapping to `step`). A value of the wrong type raises a Lua error. `set` returns the value actually stored. Undeclared keys are stored as given.
- `fablex.config.set(key, nil)` resets the key to its default.

React to changes with `fablex.config.on_change`:

```lua
-- Called for this mod's own keys, whoever changed them: "script", "menu" or "reload".
fablex.config.on_change("cheats", function(key, value, old_value, source)
  fablex.log.info(key .. " changed from " .. tostring(old_value) .. " to " .. tostring(value))
  apply_cheats()
end)
```

The optional first argument filters by key: `"cheats"` matches `cheats` and every key under it. `on_change` returns a subscription id for `fablex.events.off`.

Every change is also emitted on the event bus as **`config.changed`** with the payload `{ mod_id, key, value, old_value, source }`, so one mod can follow another's settings with `fablex.events.on("config.changed", ...)`. `fablex.config.reload()` (after the file was edited outside the game) emits one event per value that changed.

Event handlers run on the game's frame thread right after the change, so keep them short (the usual [frame budget](/cookbook/tier2-lua-scripting/#keep-frames-smooth) applies).

## How it is built

The menu is its own crate, `fablex-settings-menu`, that no core crate depends on. The runtime installs it after mods load when the overlay is on and `[settings_menu] enabled` is not `false`. It only uses public host APIs (the script host's settings calls and the overlay window registry), so it can move into a separately distributed plugin later without changing how mods describe their settings.
