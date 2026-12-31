---
title: Stability and deprecation policy
description: What FableExt promises not to break from launch, what stays experimental, how deprecated functions are announced, and what happens when the game updates.
---

FableExt makes one promise to mod authors: **a mod written against the launch release keeps loading on later FableExt releases.** This page explains what that covers and how we announce changes.

The promise is about the first of these two things, which are easy to mix up:

- **Shape** is what your code sees: function names, arguments, return types and manifest fields. FableExt controls these, so we can promise to keep them.
- **Availability** is whether a feature works on the game build you are running. A game patch can move code, so nobody can promise that.

## Stable from launch

These don't depend on the game. They keep their shape from the first public release (0.1.0) on, even though FableExt's version number starts with `0.`:

| Surface | What stays the same |
| :--- | :--- |
| Game-independent Lua API (`fablex` lifecycle globals, timers & tasks, `fablex.log`, `fablex.config`, `fablex.events`, `fablex.cosave`, `fablex.interop`, `fablex.mod`, `fablex.hooks`, `fablex.pipeline`, `fablex.contracts`) | Every function's name, arguments and return types, and the lifecycle globals (`on_init`, `on_tick`, `on_world_pre_init`, `on_world_ready`, `on_reload`, `on_save`, `on_load`, `on_shutdown`). New functions and new optional arguments can be added. |
| `manifest.json` (`schema_version: 1`) | Every field and its meaning. New optional fields can be added. A manifest that is valid today stays valid. |
| Patch files (`*.patch.json`) | Every operation, selector rule and field. New operations can be added. |
| Settings files (`config.defaults.toml`, `config.ui.toml`) | Every field and its meaning. |
| Error codes (`FX-E*`, `FX-W*`, `FX-I*`) | A code keeps its meaning. Codes are added, never reused. |

Nothing on this list is removed or changed without a deprecation first (see below). For the Lua API, a test compares every build with [the list of stable functions](https://github.com/fallenclocks/fable-ext/blob/main/sdk-types/stable_lua_api.json) and fails if one is missing or takes or returns something else.

## Preview until verified in game

These Lua namespaces touch the game and were designed against a mock before launch. Each namespace is marked **Preview** in the [Lua API reference](/reference/lua/) and the LuaLS stubs (`.fablex/types/fablex_api.lua`), and moves to **Stable** once it has run against the real game (targeting the first game patch, alongside the native ABI):

| Surface | Why it is in preview |
| :--- | :--- |
| Game-facing Lua API (`fablex.player`, `fablex.inventory`, `fablex.stats`, `fablex.world`, `fablex.residents`, `fablex.settlements`, `fablex.leases`, `fablex.addr`, `fablex.act`, `fablex.ui`, `fablex.input`) | Designed against the mock game before launch; names, arguments or return shapes may adjust once mapped to Fable's real engine structures. Every change to a preview function is called out in the release notes with its replacement. |

## Experimental (may change before 1.0)

| Surface | Why it is not frozen yet |
| :--- | :--- |
| Native plugin ABI (`fablex_sdk.h`, `abi_version`) | Checked only for mods that ship native plugin DLLs (`tiers.plugins`); Lua and data mods may omit `abi_version`. The host declares an inclusive supported ABI range (`FABLEX_ABI_MIN_MAJOR.FABLEX_ABI_MIN_MINOR`..=`FABLEX_ABI_MAJOR.FABLEX_ABI_MINOR`, currently `0.3..=0.3`) so moving to `1.0` can keep accepting plugins built for the last `0.x` ABI without forcing rebuilds. Out-of-range plugins fail with `FX-E108` stating whether to update the mod or update FableExt. New host functions are only ever appended to the end of the table, and the Rust SDK marks old functions with `#[deprecated]`. |
| Lua functions with no game side yet (`fablex.actors`, `fablex.tags`, `fablex.bodies`, `fablex.morphs`, `fablex.content`, and `set_npc_attitude`, `play_stock_emote` and `register_interact_prompt` in `fablex.act`) | They do nothing in Fable yet, and they may change when we write the part that talks to the game. Changes are listed in the release notes. See [Experimental features](/reference/experimental/). |
| RPG domains (`fablex.domains.*`, `required_domains`) | Parked until the game is mapped; see [RPG domains](/reference/rpg-domains/). |
| Capability names other than the always-on ones (`core.interop`, `core.leases`, `cosave.actor`, `cosave.pairing`, `patch.set_if_default`, `pipeline.v1`, `actuator.show_toast`, `actuator.set_world_flag`) | They turn on as the game is mapped; see [capability flags](/reference/abi-sdk-lua/#capability-flags). |
| Item, stat and address IDs | They name things in the game, so they come from the game build. See below. |

## Deprecation

When a stable function has to change, the old name stays and keeps working. It is **deprecated**:

1. The function is listed in `DEPRECATED_LUA_API` (`crates/fablex-script/src/deprecation.rs`) with the version that deprecated it and its replacement.
2. Editors with the LuaLS stubs (`.fablex/types/fablex_api.lua`) show it struck through, with the replacement.
3. `fablex check` reports `FX-E404` (a warning) for each script and line that names it.
4. In the game, the first call from each mod logs one `FX-E404` warning naming the mod, the function and the replacement. Later calls log nothing, so the log doesn't fill up.

A deprecated function keeps working for **at least six months after the release that first warns about it**, and is never removed in that same release. Each removal is listed in the release notes of the release before it.

Nothing is deprecated today.

## When the game updates

A game patch doesn't change the shape of FableExt, but it can change what is available:

- **Gameplay functions report unavailable.** `fablex.player.is_available()` (and the same on `inventory` and `stats`) returns `false` when the game code it needs could not be found on the new build, until a new ID table covers it. A build can lose some functions and keep others, and `is_available("set_health")` asks for one. The functions still exist and still take the same arguments. Call `is_available()` first and do nothing when it is `false`.
- **Only mods that need a missing ID are paused.** A mod that lists an ID in `requires_ids` that does not resolve on the new build is disabled with `FX-E304`. Every other mod keeps loading. See [Address Library](/reference/address-library/).
- **You usually need a new ID table and no new mods.** Mods do not need to be rebuilt for a game patch. (A FableExt update that drops the plugin's ABI version from its supported range is different: see `FX-E108` above.)

A major game update can be different. If the game's engine or compiler changes so much that many IDs can't be found again, FableExt moves on to the new game version and says so in the release notes. We will tell authors which IDs are gone and what replaces them. See [Era breaks](/reference/address-library/#era-breaks).

## Revisit after the first game patch

We wrote this policy before Fable shipped. After the first game patch we will check whether the split between shape and availability held up, and confirm or adjust this page. Any change is listed in the release notes.
