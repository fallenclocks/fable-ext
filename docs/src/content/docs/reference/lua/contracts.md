---
title: "fablex.contracts"
description: "Lua API reference for fablex.contracts."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Stable from launch, because it doesn't depend on the game (see the [stability policy](/reference/stability/)).

Lets a mod ask a question that any installed mod can answer. The answers are combined by a fixed rule, and you get a neutral value when no mod answers. See [Shared contracts & actuators](/reference/contracts/).

## `fablex.contracts.provide`

```text
fablex.contracts.provide(name, handler) -> FablexGatherRule
```

Registers a handler that answers a shared contract (`contract.<name>` or `<mod_id>:<name>`). It must not change anything. For custom contracts, pass the gather rule as the second argument.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `name` | `string` |  |
| `handler` | `fun(query: FablexJsonValue): FablexJsonValue` |  |

**Returns:** `FablexGatherRule`

**Errors:** Raises an error for an invalid contract name, mismatched gather rule, or non-function handler.

```lua
fablex.contracts.provide("contract.heat_source", function(query)
  return (query and query.radius or 0) >= 2.0
end)
```

## `fablex.contracts.ask`

```text
fablex.contracts.ask(name, query?, default_gather?) -> FablexJsonValue
```

Asks a shared contract and returns the combined answer, or the rule's neutral value when no mod answers.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `name` | `string` |  |
| `query` | `FablexJsonValue` | optional |
| `default_gather` | `FablexGatherRule` | optional |

**Returns:** `FablexJsonValue`

**Errors:** Raises an error for an invalid contract name or unknown gather rule.

```lua
local warm = fablex.contracts.ask("contract.heat_source", { position = { 0, 0, 0 }, radius = 3.0 })
fablex.log.info("near heat source: " .. tostring(warm))
```

## `fablex.contracts.list`

```text
fablex.contracts.list() -> FablexContractInfo[]
```

Lists the shared contracts in use and the mods that answer them.

**Returns:** `FablexContractInfo[]`

```lua
for _, info in ipairs(fablex.contracts.list()) do
  fablex.log.info(info.name .. " (" .. info.gather .. "): " .. #info.providers .. " provider(s)")
end
```

## Types

### `FablexContractInfo`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `name` | `string` |  |
| `gather` | `FablexGatherRule` |  |
| `providers` | `string[]` |  |

### `FablexJsonValue`

`FablexJsonScalar|FablexJsonValue[]|table<string, FablexJsonValue>`

### `FablexGatherRule`

`"any"|"all"|"sum"|"min"|"max"|"list"|"first"`
