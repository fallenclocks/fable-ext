---
title: For mod manager authors
description: The commands and files a mod manager can use to show FableExt's conflicts, the mods it switches off, and why.
---

The MO2 plugin and the Vortex extension use only what is on this page, so any other mod manager can do the same. We may add fields to these formats, so ignore the ones you don't know.

## Before the game starts: `fablex check --json`

```bash
fablex check <FableExtMods> --json [--load-order <file>]
```

The exit code is `1` when there is an error, and the JSON is complete either way. Three fields matter most to a mod manager:

- `load_order`: the mods in the order they load. A mod in `switched_off` can still be in this list.
- `diagnostics`: every problem, with `code`, `severity`, `mods`, `what`, `why` and `how_to_fix`. The [error code list](/reference/error-codes/) explains each code.
- `switched_off`: the mods that will not load at the next game start. The field is absent when there are none. Mods that the player switched off are not in it.

```json
{
  "switched_off": {
    "winter_blades": {
      "code": "FX-E209",
      "reason": "Mods 'winter_blades' and 'summer_blades' cannot be used together.",
      "kept": "summer_blades"
    }
  }
}
```

`reason` is written for the player. `kept` is there only when two mods cannot be used together, and names the one that stays on: the one that loads first. A player who wants the other one can switch `kept` off or change the load order.

When a mod is in two folders, FableExt uses the newer version and reports `FX-E101` as a warning. The message names the folder it uses, and `how_to_fix` names the ones to delete.

To find patches that a game update broke, add `--game <game folder>`. Each one gets an `FX-W217` or `FX-W218` warning, and `game_files.found` lists the game's files that were compared. A replacement file whose path is not in the game gets `FX-W219`. This reads the game's folder, so it can take longer on a slow disk. See [`fablex check`](/reference/cli/#fablex-check).

## Which mods change the same things: `fablex conflicts --json`

```bash
fablex conflicts <FableExtMods> --json [--mod <mod_id>]
```

This lists files, values and keys that more than one mod changes, including overlaps that work fine. The format is `fablex.conflicts/1`. See [`fablex conflicts`](/reference/cli/#fablex-conflicts).

## After the game started: `last_boot.json`

FableExt writes `FableExtMods/_runtime/logs/last_boot.json` at every game start (`_runtime/logs/last_boot.json` in MO2's Overwrite folder). It shows what really happened, and you can read it without the `fablex` CLI.

```json
{
  "schema": "fablex.last-boot/1",
  "ts_unix": 1797984000,
  "fablex_version": "0.1.0",
  "safe_mode": "off",
  "loaded_mods": ["summer_blades"],
  "disabled_mods": { "winter_blades": ["FX-E209"] },
  "disabled_reasons": {
    "winter_blades": "Mods 'winter_blades' and 'summer_blades' cannot be used together.",
    "old_blades": "You switched this mod off"
  }
}
```

`disabled_mods` holds the mods that an error kept off. `disabled_reasons` has a sentence for each of them, and for the mods the player switched off.

## Files a mod manager can write

- `FableExtMods/fablex_load_order.json` sets the order, and which mods are on. Its format is [`load_order.schema.json`](/reference/schemas/).
- `FableExtMods/_config/disabled_mods.toml` holds the mods the player switched off: `disabled = ["old_blades"]`. The F10 menu writes the same file, so read it again before you change it. Or use `fablex mods enable` and `fablex mods disable`.

Both take effect at the next game start.

## Finding the CLI

`fablex` is a separate download, so ask the player where it is or look in `PATH`. Don't run a `fablex.exe` from a mods folder, because any mod could have put it there.
