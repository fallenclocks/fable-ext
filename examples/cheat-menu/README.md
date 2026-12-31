# Cheat Menu (`cheat-menu`)

A cheat mod for players, with a window that opens with F7. We plan to put it on Nexus Mods with its
own page. It's also a complete example of a mod that keeps working when the game build has only
some of the functions it wants.

- **Health:** god mode, a full heal, and sliders for max health and the damage you deal.
- **Items:** search for an item, pick how many, and add it.
- **Gold and stats:** add or take away gold, and see or change a stat.

Everything is off until the player turns it on. A cheat that the game build doesn't have is greyed
out, and the other cheats still work.

## Quick check in the mock game

Run the commands from the folder that contains `examples/`. [How to get `fablex`](../README.md#get-the-tools).

```bash
fablex test examples/cheat-menu
fablex run examples/cheat-menu
fablex run examples/cheat-menu --no-gameplay
```

```text
Cheat Menu ready: 7 of 7 cheats work in this version of the game
```

With `--no-gameplay` the line says `0 of 7`, which is what you get in Fable until the functions are
mapped.

## Try it in the game

```bash
fablex dev examples/cheat-menu --game "C:/Program Files (x86)/Steam/steamapps/common/Fable"
```

## What turns each cheat on

The mod asks FableExt for each function when a save loads. It has no list of its own and no
`requires_ids`, because one missing ID there would switch the whole mod off. When the ID table gets a
[recipe](https://fablex.dev/reference/address-library/#gameplay-recipes), the cheat starts to work
without a new version of the mod.

| Cheat | What the ID table's `gameplay` block needs |
| :--- | :--- |
| God mode | `player.set_god_mode` |
| Full heal | `player.set_health`, `player.get_max_health` |
| Max health | `player.set_max_health`, `player.get_max_health`, `player.get_health`, `player.set_health` |
| Damage you deal | `player.set_damage_multiplier` |
| Items | `inventory.add_item`, `inventory.get_count`, and each item in `items` |
| Gold | `fable:gold` in `items` as a `field`, or with the `inventory` functions |
| Stats | `stats.get`, `stats.set`, and each stat in `stats` |

`fable:gold` is the only game ID in the code (`cheats.GOLD` in `scripts/cheats.lua`), and it's a
placeholder. Item and stat names come from the ID table, and the menu turns `fable:health_potion`
into "Health potion".

### Check these in the real game

The mock game can't answer them:

- Does god mode stay on after dying, fast travel and a cutscene?
- Is max health still right after saving, closing the game and loading? And after a level?
- Do gold, items and stats stay after a save and a load?
- Does F7 do something else in Fable?
- Are there items that break a quest or the save when they are added?

## The files

| File | What's in it |
| :--- | :--- |
| [`scripts/init.lua`](./scripts/init.lua) | The window, its buttons and the key |
| [`scripts/cheats.lua`](./scripts/cheats.lua) | What each cheat does in the game |
| [`tests/cheat_menu.test.lua`](./tests/cheat_menu.test.lua) | Tests that press the buttons in the mock game |

For a smaller version to start from, see
[Write a cheat mod](https://fablex.dev/cookbook/write-a-cheat-mod/). The text for the Nexus page is in
[`release/nexus/cheat-menu/`](../../release/nexus/cheat-menu/).
