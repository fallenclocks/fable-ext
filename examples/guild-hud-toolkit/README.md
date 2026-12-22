# Guild HUD Toolkit

A larger example mod that shows how these parts work together:

- **Config-driven Tier-1 patches** (`patches/guild_bounties.patch.json` using `when.config` and `value_from_config`)
- **Conditional settings UI with color picker** (`config.ui.toml` using `type = "color"` and `visible_when`)
- **Rich overlay widgets** (`fablex.ui` `tab_bar`, `input_text`, `collapsing_header`, `same_line`, `selectable`, colored `label`)
- **Manifest keybinds** (`manifest.json` `keybinds` + `fablex.input.on_keybind`)
- **Offline Lua unit tests** (`tests/guild_hud.test.lua`)
- **Declarative FOMOD packaging** (`fomod.toml`)

## Try it

```bash
fablex test examples/guild-hud-toolkit
fablex run examples/guild-hud-toolkit --frames 60 --profile
fablex pack examples/guild-hud-toolkit --out /tmp/guild_hud_toolkit.zip
```
