# Hero Boost (`first-lua-mod`)

Turns on god mode, doubles your damage and hands you three health potions. It's the finished mod
from the [first Lua mod tutorial](https://fablex.dev/tutorials/first-lua-mod/), so start here if
you're new to modding with FableExt.

## Quick check in the mock game

Run the commands from the folder that contains `examples/`. [How to get `fablex`](../README.md#get-the-tools).

```bash
fablex run examples/first-lua-mod
```

```text
Hero Boost loaded
Gave 3 health potions (now 3)
God mode on, damage x2.0
```

## Try it in the game

```bash
fablex dev examples/first-lua-mod --game "C:/Program Files (x86)/Steam/steamapps/common/Fable"
```

The player and inventory functions need to be mapped for your game build first. Until they are, the
mod logs a warning and changes nothing. Add `--no-gameplay` to the `fablex run` command to see that
warning.

## Settings

Change these in `config.defaults.toml`. Players change them in
`FableExtMods/_config/first-lua-mod.toml`.

| Setting | Default | What it does |
| :--- | :--- | :--- |
| `god_mode` | `true` | You can't die. When it's off, the mod refills your health every 5 seconds instead. |
| `damage_multiplier` | `2.0` | Multiplies the damage you deal. |
| `potions` | `3` | How many health potions you get each time a save loads. |

All the code is in [`scripts/init.lua`](./scripts/init.lua).
