---
title: Shared Contracts & Actuators
description: Multi-provider mod questions (`fablex.contracts.*`) and the single validated world-mutation door (`fablex.act.*`).
---

FableExt provides two complementary coordination primitives for mods:

- **Shared contracts (`fablex.contracts.*`)** let a mod ask a question to *whoever is installed* without knowing specific mod IDs.
- **Actuators (`fablex.act.*` and `FablexHostApi::actuate`)** provide a single validated, capability-gated, save-state-classified door for mutating game state.

## Shared Contracts (`fablex.contracts`)

Unlike direct interfaces (`fablex.interop`, where one named mod owns `<mod_id>/<name>`), a **contract** is an open question answered by zero, one, or many mods. The runtime gathers all answers with a fixed rule and returns a neutral value when no provider is installed, so callers never have to probe who else is loaded.

### Rules

1. **Gather rules and neutral values:**
   - `"any"` — returns `true` if any provider returns `true`, neutral `false`.
   - `"all"` — returns `true` if all providers return `true`, neutral `true`.
   - `"sum"` — sums finite numeric answers, neutral `0.0`.
   - `"min"` — smallest finite numeric answer, neutral `nil`.
   - `"max"` — largest finite numeric answer, neutral `nil`.
   - `"list"` — concatenates array answers (or appends non-nil scalar answers), neutral `{}`.
   - `"first"` — first non-nil answer in deterministic load order, neutral `nil`.
2. **Naming:**
   - Unprefixed names starting with `contract.` (such as `contract.heat_source`) are reserved for specifications shipped under `contracts/` in FableExt.
   - Mod-defined contracts use `<mod_id>:<name>` (for example `campfire:warmth_tier`).
3. **Pure and budgeted:** Contract handlers run inside a pure phase (no actuators or world writes) and obey the mod's Lua frame budget. A provider that raises an error is skipped for that query and receives a supervisor strike; quarantined mods have their contract providers detached automatically. A provider is also skipped when its own mod asks the question, so add your own answer yourself.
4. **Contracts vs. Value Pipelines:** Values computed by the game itself (damage, shop prices, carry weight) are [value pipeline seams](/reference/lua/pipeline/). Questions one mod asks other mods are contracts. Nothing is both.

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

### Built-in Draft Specifications (`contracts/*.json`)

These four specifications are experimental drafts until Fable's live systems are mapped:

| Contract | Gather rule | Neutral | Query fields | Answer shape |
| :--- | :--- | :--- | :--- | :--- |
| `contract.heat_source` | `any` | `false` | `position: [x, y, z]`, `radius: number` | `boolean` |
| `contract.economy.tax` | `sum` | `0.0` | `region: string`, optional `kind: string` | `number` (fractional rate addend) |
| `contract.crime.witness` | `list` | `{}` | `act: string`, `position: [x, y, z]`, optional `actor: string` | `string[]` (persistent actor IDs) |
| `contract.reputation.deed` | `list` | `{}` | `deed: string`, optional `region: string`, `magnitude: number` | `{ axis, delta, scope? }[]` |

Declare provided or used contracts in `manifest.json` under `"contracts": { "provides": [...], "uses": [...] }`.

## Actuators (`fablex.act`)

Every world-mutating request passes through one actuator door (`fablex.act.*` in Lua, `HostApi::actuate` / `FablexHostApi::actuate` in native plugins, as well as `fablex.inventory.add_item` and `fablex.stats.set`).

Each call:

- Validates typed arguments before any bridge sees them.
- Refuses inside pure pipeline phases or shared contract handlers (`reason = "pure_phase"`), and while the calling mod is suspended (`reason = "suspended"`).
- Records an `actuator` breadcrumb for crash attribution.
- Gates engine-backed mutations behind `actuator.<name>` capabilities; calling an unavailable actuator returns `{ status = "unavailable" }` with **no supervisor strike**.
- Classifies save persistence so players know what happens if a mod is uninstalled mid-playthrough:
  - **`ephemeral`** — not persisted in any save (gone when removed).
  - **`vanilla_state`** — writes only base-game IDs/values into vanilla save state (remains safely after removal).
  - **`mod_state`** — mod content or `<mod_id>:*` flags stored in the co-save under isolation rules (parked cleanly after removal).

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

`AdjustGold`, `SpawnItem` and `ModifyStat` turn on by themselves when the ID table has the [gameplay recipes](/reference/address-library/#gameplay-recipes) they need.
