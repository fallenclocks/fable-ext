---
title: "fablex.pipeline"
description: "Lua API reference for fablex.pipeline."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Stable from launch (game-independent surface; see the [stability policy](/reference/stability/)).

Phase-ordered value pipelines for composable numbers (`Validate -> BaseOverride -> Additive -> Multiplicative -> Clamp -> PostCommit`). Additive, Multiplicative, and Clamp handlers compose independently of load order. Pure phases (`validate`, `override`, `add`, `multiply`, `clamp`) must not perform side effects; use `after` (`PostCommit`) to act on the final value.

## `fablex.pipeline`

```text
fablex.pipeline(seam) -> FablexPipeline
```

Returns a phase-ordered value pipeline handle for `seam` (for example `"economy.price"` or `"combat.damage"`). Additive, Multiplicative, and Clamp handlers compose in canonical phase order independently of load order. Handlers run when the game works the value out, if `fablex.has("pipeline." .. seam)` is true on this build. The game can do that on any of its threads and waits for the answer, so only work with `ev` and with values you already have, and leave the rest to `fablex.after(0, fn)`. A field of `ev` that this build does not know is nil. `economy.price`: `base_price`, `shop_id`, `item_id`, `is_buying`, `reputation_modifier`. `economy.property_income`: `base_amount`, `property_id`, `settlement_id`, `is_wage`. `economy.job_reward`: `base_gold`, `job_id`, `quality_tier`. `combat.damage`: `base_damage`, `attacker`, `attacker_is_player`, `defender`, `defender_is_player`, `damage_kind`, `is_critical`.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `seam` | `string` |  |

**Returns:** `FablexPipeline`

**Errors:** Raises an error if `seam` is not a valid lowercase dotted seam name.

```lua
local price = fablex.pipeline("economy.price")
price:multiply(function(ev)
  if ev.is_buying then return 0.9 end
end)
```

## `FablexPipeline:add`

```text
FablexPipeline:add(fn) -> FablexPipelineHandle
```

Registers a pure Additive handler on this seam (`fn(ev) -> number?`).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `fn` | `fun(ev: table<string, any>): number?` |  |

**Returns:** `FablexPipelineHandle`

**Errors:** Raises an error if `fn` is not a function.

```lua
local price = fablex.pipeline("economy.price")
price:add(function(ev)
  if ev.is_buying then return 5 end
end)
```

## `FablexPipeline:multiply`

```text
FablexPipeline:multiply(fn) -> FablexPipelineHandle
```

Registers a pure Multiplicative handler on this seam (`fn(ev) -> number?`).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `fn` | `fun(ev: table<string, any>): number?` |  |

**Returns:** `FablexPipelineHandle`

**Errors:** Raises an error if `fn` is not a function.

```lua
local price = fablex.pipeline("economy.price")
price:multiply(function(ev) return 0.9 end)
```

## `FablexPipeline:override`

```text
FablexPipeline:override(fn, opts?) -> FablexPipelineHandle
```

Registers a pure BaseOverride handler on this seam. Strong overrides require the seam in `manifest.json` `pipeline_overrides`.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `fn` | `fun(ev: table<string, any>): number?` |  |
| `opts` | `FablexPipelineOverrideOpts` | optional |

**Returns:** `FablexPipelineHandle`

**Errors:** Raises an error if `fn` is not a function, if `opts.priority` is not an integer, or if a strong override targets a seam not listed in `manifest.json` `pipeline_overrides` (`FX-E252`).

```lua
local price = fablex.pipeline("economy.price")
price:override(function(ev) return 40 end, { weak = true })
```

## `FablexPipeline:clamp`

```text
FablexPipeline:clamp(fn) -> FablexPipelineHandle
```

Registers a pure Clamp handler on this seam (`fn(ev) -> { min?: number, max?: number }?`).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `fn` | `fun(ev: table<string, any>): FablexPipelineClamp?` |  |

**Returns:** `FablexPipelineHandle`

**Errors:** Raises an error if `fn` is not a function.

```lua
local price = fablex.pipeline("economy.price")
price:clamp(function(ev) return { min = 1 } end)
```

## `FablexPipeline:validate`

```text
FablexPipeline:validate(fn) -> FablexPipelineHandle
```

Registers a pure Validate handler on a vetoable seam (`fn(ev) -> false, reason` to veto).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `fn` | `fun(ev: table<string, any>): boolean?, string?` |  |

**Returns:** `FablexPipelineHandle`

**Errors:** Raises an error if `fn` is not a function or if the seam is not vetoable.

```lua
local price = fablex.pipeline("economy.price")
price:validate(function(ev)
  if ev.shop_id == "closed_shop" then
    return false, "The shop is closed"
  end
end)
```

## `FablexPipeline:after`

```text
FablexPipeline:after(fn) -> FablexPipelineHandle
```

Registers a PostCommit observer (`fn(ev, result)`). Side effects are permitted here.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `fn` | `fun(ev: table<string, any>, result: FablexPipelineResult)` |  |

**Returns:** `FablexPipelineHandle`

**Errors:** Raises an error if `fn` is not a function.

```lua
local price = fablex.pipeline("economy.price")
price:after(function(ev, result)
  fablex.log.info("final price: " .. tostring(result.value))
end)
```

## `FablexPipeline:constant`

```text
FablexPipeline:constant(kind, value, opts?) -> FablexPipelineHandle
```

Registers a standing constant contribution (`"add"`, `"multiply"`, `"override"`, or `"clamp"`).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `kind` | `"add"\|"multiply"\|"override"\|"clamp"` |  |
| `value` | `number\|FablexPipelineClamp` |  |
| `opts` | `FablexPipelineOverrideOpts` | optional |

**Returns:** `FablexPipelineHandle`

**Errors:** Raises an error for unknown kinds, non-finite numbers, invalid clamp bounds, or undeclared strong overrides.

```lua
local price = fablex.pipeline("economy.price")
price:constant("multiply", 1.1)
```

## `FablexPipelineHandle:remove`

```text
FablexPipelineHandle:remove() -> removed: boolean
```

Detaches this pipeline handler or constant.

**Returns:** `boolean` removed

```lua
local price = fablex.pipeline("economy.price")
local fee = price:constant("add", 5)
fee:remove()
```

## Types

### `FablexPipeline`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `seam` | `string` |  |

Methods: [`FablexPipeline:add`](#fablexpipelineadd), [`FablexPipeline:multiply`](#fablexpipelinemultiply), [`FablexPipeline:override`](#fablexpipelineoverride), [`FablexPipeline:clamp`](#fablexpipelineclamp), [`FablexPipeline:validate`](#fablexpipelinevalidate), [`FablexPipeline:after`](#fablexpipelineafter), [`FablexPipeline:constant`](#fablexpipelineconstant)

### `FablexPipelineHandle`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `id` | `integer` |  |

Methods: [`FablexPipelineHandle:remove`](#fablexpipelinehandleremove)

### `FablexPipelineOverrideOpts`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `priority` | `integer` | may be nil; Higher wins among equal-strength overrides (default 0). |
| `weak` | `boolean` | may be nil; Yields to any strong override (default false). |

### `FablexPipelineClamp`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `min` | `number` | may be nil |
| `max` | `number` | may be nil |

### `FablexPipelineResult`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `value` | `number` | Final resolved value. |
| `base` | `number` | Unmodified base value. |
| `flags` | `integer` | Bitmask of resolution flags. |
| `reentrant` | `boolean` | True if this evaluation was re-entrant. |
| `vetoed` | `{ mod_id: string, reason: string }` | may be nil |
| `override_winner` | `string` | may be nil |
| `override_rival` | `string` | may be nil |
| `trace` | `string` | may be nil |
