---
title: Shared contracts & actuators
description: How a mod asks a question that any other mod can answer (`fablex.contracts.*`), and how mods change the game (`fablex.act.*`).
---

This page covers two ways for mods to work together:

- With **shared contracts (`fablex.contracts.*`)**, a mod can ask a question and get an answer from *whoever is installed*, without knowing any mod IDs.
- With **actuators (`fablex.act.*` and `FablexHostApi::actuate`)**, mods change the game's state. Every change goes through the same checks, and each actuator says what happens to saves when the mod is removed.

## Shared contracts (`fablex.contracts`)

With a direct interface (`fablex.interop`), one named mod owns `<mod_id>/<name>`. A **contract** is an open question that no mod, one mod or many mods can answer. FableExt combines the answers with a fixed rule, and returns a neutral value when nobody answers, so the caller doesn't have to check who else is installed.

### Rules

1. **Gather rules and neutral values:**
   - `"any"` returns `true` if any provider returns `true`. Neutral: `false`.
   - `"all"` returns `true` if all providers return `true`. Neutral: `true`.
   - `"sum"` adds up the finite numeric answers. Neutral: `0.0`.
   - `"min"` returns the smallest finite numeric answer. Neutral: `nil`.
   - `"max"` returns the largest finite numeric answer. Neutral: `nil`.
   - `"list"` joins array answers (or appends non-nil scalar answers). Neutral: `{}`.
   - `"first"` returns the first non-nil answer in load order. Neutral: `nil`.
2. **Naming:**
   - Unprefixed names starting with `contract.` (such as `contract.heat_source`) are reserved for specifications shipped under `contracts/` in FableExt.
   - Mod-defined contracts use `<mod_id>:<name>` (for example `campfire:warmth_tier`).
3. **Limits:** a contract handler can't use actuators or write to the world, and its time counts toward the mod's Lua frame budget. A provider that raises an error is skipped for that query and gets a strike. The providers of a quarantined mod are removed. A provider is also skipped when its own mod asks the question, so add your own answer yourself.
4. **Contracts or value pipelines:** values that the game itself computes (damage, shop prices, carry weight) are [value pipeline seams](/reference/lua/pipeline/). Questions that one mod asks other mods are contracts.

### Example

```lua
-- Provider mod (e.g. campfire_mod)
fablex.contracts.provide("contract.heat_source", function(query)
  return query.radius >= 3.0
end)

-- Caller mod (works even when campfire_mod is not installed)
local warm = fablex.contracts.ask("contract.heat_source", {
  position = { 10.0, 0.0, 5.0 },
  radius = 4.0,
})
-- Returns `false` when zero providers are installed.
```

### Built-in draft specifications (`contracts/*.json`)

These four are drafts and may change once we have mapped the matching systems in Fable:

| Contract | Gather rule | Neutral | Query fields | Answer shape |
| :--- | :--- | :--- | :--- | :--- |
| `contract.heat_source` | `any` | `false` | `position: [x, y, z]`, `radius: number` | `boolean` |
| `contract.economy.tax` | `sum` | `0.0` | `region: string`, optional `kind: string` | `number` (fractional rate addend) |
| `contract.crime.witness` | `list` | `{}` | `act: string`, `position: [x, y, z]`, optional `actor: string` | `string[]` (persistent actor IDs) |
| `contract.reputation.deed` | `list` | `{}` | `deed: string`, optional `region: string`, `magnitude: number` | `{ axis, delta, scope? }[]` |

Declare provided or used contracts in `manifest.json` under `"contracts": { "provides": [...], "uses": [...] }`.

## Actuators (`fablex.act`)

Every request to change the world goes through an actuator: `fablex.act.*` in Lua, `HostApi::actuate` / `FablexHostApi::actuate` in native plugins, and also `fablex.inventory.add_item` and `fablex.stats.set`.

Each call:

- Checks the types of its arguments before anything reaches the game.
- Is refused inside pipeline phases and shared contract handlers that must not change anything (`reason = "pure_phase"`), and while the calling mod is suspended (`reason = "suspended"`).
- Leaves an `actuator` breadcrumb, so a crash report can name the mod.
- Needs the capability `actuator.<name>` if it depends on the game. Without it the call returns `{ status = "unavailable" }`, and that is **not a strike**.
- Has a persistence class, which says what happens if the player uninstalls the mod partway through a game:
  - **`ephemeral`**: not saved anywhere, so it is gone when the mod is removed.
  - **`vanilla_state`**: writes only base-game IDs and values into the game's own save, where they stay after the mod is removed.
  - **`mod_state`**: mod content or `<mod_id>:*` flags, stored in the co-save and set aside when the mod is removed.

| Actuator | Capability | Persistence class | Notes |
| :--- | :--- | :--- | :--- |
| `AdjustGold` | `actuator.adjust_gold` | `vanilla_state` | Non-zero integer `amount` up to 999,999 either way, optional `reason`. |
| `SpawnItem` | `actuator.spawn_item` | `vanilla_state` (`fable:*`) / `mod_state` (mod items) | Mod-range items require `cosave.isolation`. |
| `ModifyStat` | `actuator.modify_stat` | `vanilla_state` | Permanent stat write; use pipeline constants for timed buffs. |
| `SetNpcAttitude` | `actuator.set_npc_attitude` | `vanilla_state` | Finite attitude in `[-100, 100]`. |
| `ShowToast` | `actuator.show_toast` | `ephemeral` | Core-implemented via runtime notices (always available). |
| `PlayStockEmote` | `actuator.play_stock_emote` | `ephemeral` | Plays a stock emote by ID (paired with `actor_control` lease). |
| `SetWorldFlag` | `actuator.set_world_flag` | `mod_state` (`<mod_id>:*`) / `vanilla_state` (`fable:*`) | Mod-owned flags are core-implemented in co-save; vanilla flags require bridge support. Read your own flags back with `fablex.act.get_world_flag` or `HostApi::world_flag`. |
| `RegisterInteractPrompt` | `actuator.register_interact_prompt` | `ephemeral` | Registers a world interaction prompt for `target_id`. |

`AdjustGold` answers with what really happened: `result.applied` is the change and `result.balance` is what the player holds now. Taking 100 gold from a player who has 30 gives `applied = -30` and `balance = 0`, so check the balance first if your mod sells something.

`SetNpcAttitude`, `PlayStockEmote` and `RegisterInteractPrompt` are [experimental](/reference/experimental/): they return `unavailable` in Fable, whatever the ID table has.

`AdjustGold`, `SpawnItem` and `ModifyStat` turn on by themselves when the ID table has the [gameplay recipes](/reference/address-library/#gameplay-recipes) they need.
