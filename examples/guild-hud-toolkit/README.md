# Guild HUD Toolkit

A larger example mod that uses these together:

- **Patches that follow the mod's settings** (`patches/guild_bounties.patch.json` using `when.config` and `value_from_config`)
- **A settings page with a color picker and conditional options** (`config.ui.toml` using `type = "color"` and `visible_when`)
- **Overlay widgets** (`fablex.ui` `tab_bar`, `input_text`, `collapsing_header`, `same_line`, `selectable`, colored `label`)
- **Keybinds in the manifest** (`manifest.json` `keybinds` + `fablex.input.on_keybind`)
- **Lua unit tests** (`tests/guild_hud.test.lua`)
- **FOMOD packaging** (`fomod.toml`)

## Try it

```bash
fablex test examples/guild-hud-toolkit
fablex run examples/guild-hud-toolkit --frames 60 --profile
fablex pack examples/guild-hud-toolkit --out /tmp/guild_hud_toolkit.zip
```
