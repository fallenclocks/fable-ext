---
title: "fablex.bodies"
description: "Lua API reference for fablex.bodies."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Experimental.

:::caution[Not in Fable yet]
These functions only have a full effect in the mock game. The part that talks to Fable isn't written yet, so a mod for launch shouldn't depend on them. Names, arguments and return values may change. See [Experimental features](/reference/experimental/).
:::

Body packages that mods declare in `character/bodies.json`, and assigning them to actors. See [Character data](/reference/character-data/#lua-api).

## `fablex.bodies.list`

```text
fablex.bodies.list() -> FablexBodyPackageInfo[]
```

Every registered body package.

**Returns:** `FablexBodyPackageInfo[]`

```lua
for _, package in ipairs(fablex.bodies.list()) do
  fablex.log.info(package.id .. " (" .. package.family .. ")")
end
```

## `fablex.bodies.get`

```text
fablex.bodies.get(actor) -> FablexBodyDecision?
```

Which body the actor has and why, or nil when it is not loaded.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `FablexActorRef` |  |

**Returns:** `FablexBodyDecision?`

```lua
local player = fablex.actors.player()
local decision = player and fablex.bodies.get(player)
if decision then
  fablex.log.info("body: " .. (decision.value or "vanilla") .. ", because " .. decision.reason)
end
```

## `fablex.bodies.assign`

```text
fablex.bodies.assign(actor, package, opts?) -> status: "applied"|"pending"|"not_applied_yet"|nil, error: string?
```

Assigns a body package to one actor, stored in this mod's per-actor co-save. Returns "applied", "pending" (applied when the actor's model is ready) or "not_applied_yet" (this game build has no `bodies.assign` capability yet), or nil and an `FX-E602`, `FX-I613` or `FX-E611` message. Also returns nil and a reason if this mod is disabled for the current save.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `FablexActorRef` |  |
| `package` | `string` |  |
| `opts` | `{exclusive?: boolean}` | optional |

**Returns:** `"applied"|"pending"|"not_applied_yet"|nil` status, `string?` error

```lua
local player = fablex.actors.player()
if player then
  local status, err = fablex.bodies.assign(player, "my_mod:athletic")
  if status == nil then
    fablex.log.warn(err)
  end
end
```

## `fablex.bodies.clear`

```text
fablex.bodies.clear(actor) -> boolean
```

Removes this mod's assignment. Returns true if there was one. Returns false without removing the assignment if this mod is disabled for the current save.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `actor` | `FablexActorRef` |  |

**Returns:** `boolean`

```lua
local player = fablex.actors.player()
if player and fablex.bodies.clear(player) then
  fablex.log.info("removed this mod's body choice")
end
```

## Types

### `FablexBodyPackageInfo`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` |  |
| `family` | `string` |  |
| `mod` | `string` |  |
| `description` | `string` |  |
| `mesh` | `string` | virtual path the package is served at |

### `FablexBodyDecision`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `registry` | `string` |  |
| `value` | `string` | may be nil; package ID, nil for the vanilla body |
| `source` | `"excluded"\|"explicit"\|"rule"\|"vanilla"` |  |
| `source_mod` | `string` | may be nil |
| `rule_id` | `string` | may be nil |
| `reason` | `string` |  |
| `code` | `string` | may be nil |
| `losers` | `table[]` |  |

### `FablexActorRef`

`integer|string|FablexActorFacts|{handle?: integer, id?: integer|string, persistent_id?: integer|string}`
