---
title: Game Object Explorer
description: Browse the game's types, address library IDs and live objects in game, in the console, and from the command line. Read-only.
---

The explorer helps you find your way around an engine that has no documentation. It shows the game's C++ types found through MSVC RTTI (names, base classes, virtual function tables), every address library ID and its state on the running build, and live objects with their known fields. It never writes game memory.

The same data is in three places:

| Where | How |
| :-- | :-- |
| In-game window | Press **F9** (`ui.explorer_hotkey`). Tabs: **Types**, **IDs**, **Inspect**. Every ID and type name has a **Copy** button. Not there with `ui.overlay_enabled = false`. |
| Console | `types [filter]`, `type <name>`, `ids [filter]`, `inspect <0xaddress or data ID>`. See [Console](/reference/console/). |
| Command line | `fablex explore --mock ...` (the mock game) or `fablex explore --exe <game.exe> ...` (types and IDs from the EXE on disk). |

:::caution[Pre-release]
Fable is not out yet. The explorer is tested against the mock game and on Cyberpunk 2077 (self-test case `explorer.index`). We don't know yet how much RTTI Fable's engine has, and we will check that early on release day.
:::

## Types

`types` lists every class that has MSVC RTTI and a vtable, with its slot count and how many field IDs describe it. `type <name>` shows one type:

```text
> type game::PlayerCharacter
game::PlayerCharacter  (.?AVPlayerCharacter@game@@)
  bases: game::Character -> game::Actor
  vtable 0x140011B08  3 slots
  [  0] 0x140001100
  [  1] 0x140001140
  [  2] 0x140001280  character.apply_damage
  fields:
    +0x130  f32  character.health  (from game::Character)
    +0x1A0  i32  player.gold  (from game::PlayerCharacter)
  instance 0x200000000 (via world.player_singleton)
```

Names accept the readable form (`game::PlayerCharacter`) or the decorated one (`.?AVPlayerCharacter@game@@`). Slots that an ID resolves to are labelled with the ID, so you can see which virtual functions are already mapped. Use a slot index in a `vtable_slot` signature to make a new function ID.

In the game, IDs are listed at once and the type index is built on a background thread the first time types are asked for (a few seconds on a large game); until then `types` says it is still indexing.

## Live objects

`inspect` takes an address (`0x...`) or a `data` ID that holds a pointer, such as a global singleton:

```text
> inspect world.player_singleton
0x200000000  game::PlayerCharacter
  +0x130  character.health = 100
  +0x1A0  player.gold = 250
  +0x1A8  player.inventory = 0x200000400
  +0x000  0000000140011B08  vtable of game::PlayerCharacter
  ...    29 zero words
```

The type comes from the object's vtable pointer. You first see the known fields of the type and its bases with their values, then the first 256 bytes as 8-byte words, with hints for vtables, code (and the IDs that point there) and pointers to objects of known types. The explorer checks that memory is readable before it reads it, and tells you when it isn't.

`type <name>` also lists instances the explorer can find without scanning memory: objects held by `data` IDs (singletons) and, in the mock game, its built-in objects. Editing values from the explorer is not in this version; use `fablex.addr.write_field` from a script.

## The mock game

`fablex explore --mock` and `fablex run` include a tiny made-up game with four classes (`game::Actor`, `game::Character`, `game::PlayerCharacter`, `Inventory`), an ID table with function, data and field IDs, and a heap with a player, an inventory and a villager. Scripts run with `fablex run` can use `fablex.addr.deref`, `read_field` and `write_field` on it, so you can write and test a cheat mod before release.

## Settings

```toml
[ui]
explorer_enabled = true   # the explorer window (needs the overlay)
explorer_hotkey = "F9"    # FX-W051 and the default if invalid
```

The runtime log names the key when the window is ready (`FX-I051`).

## Release-day survey

On the first day with the real game, record in the [Day-1 Recon Playbook](/architecture/day1-recon-playbook/):

- How many RTTI types `types` lists, and whether the gameplay classes (character, inventory, quest) are among them.
- Whether the engine has its own type registry or reflection tables (names of classes with fields) beyond RTTI, and whether it serializes types by name.
- Whether the in-memory game database can serve as the data explorer for items and stats.
- Which singletons hold the player and world, so they become `data` IDs and `inspect` works from them.
