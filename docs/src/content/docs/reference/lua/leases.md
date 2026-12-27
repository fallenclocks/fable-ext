---
title: "fablex.leases"
description: "Lua API reference for fablex.leases."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Preview until verified in game. Names, arguments and return values may still change once we have checked them in Fable, and the release notes will list every replacement (see the [stability policy](/reference/stability/)).

Exclusive control of one thing (an actor, the camera, input, time scale) so two mods do not fight over it. A refused request names the mod that holds it. See [Actor control leases](/reference/leases/).

## `fablex.leases.acquire`

```text
fablex.leases.acquire(spec) -> lease: FablexLease?, refusal: FablexLeaseRefusal?
```

Takes a lease. Returns the lease, or `nil, refusal` when another mod holds it (the refusal names it) or the kind's effect is not live on this game build. Bad requests raise an error. Leases end on release, quarantine, unload, save load and despawn.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `spec` | `FablexLeaseSpec` |  |

**Returns:** `FablexLease?` lease, `FablexLeaseRefusal?` refusal

**Errors:** Raises an error for a malformed request: unknown kind, missing or unexpected actor, missing `intent` for `equipment_hide`, a bad `priority`, or a tag over 64 bytes. A lease someone else holds is not an error: it returns `nil` and a refusal.

```lua
local lease, refusal = fablex.leases.acquire{
  kind = "actor_control",
  actor = "4242",          -- a handle, an actor from fablex.actors, or a persistent ID string
  tag = "escort quest",
  on_release = function(ev)
    fablex.log.info("lost the escort to " .. tostring(ev.by) .. " (" .. ev.reason .. ")")
  end,
}
if not lease then
  fablex.log.info("could not take the lease: " .. refusal.message)
  return
end
-- ... drive the actor, then:
lease:release()
```

## `fablex.leases.release`

```text
fablex.leases.release(lease) -> released: boolean
```

Releases one of your leases (the lease or its token).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `lease` | `FablexLease\|integer` |  |

**Returns:** `boolean` released (false if it had already ended)

**Errors:** Raises an error for another mod's lease.

```lua
local lease = fablex.leases.acquire{ kind = "camera", tag = "photo mode" }
if lease then
  fablex.leases.release(lease)
end
```

## `fablex.leases.check`

```text
fablex.leases.check(kind, actor?, key?) -> FablexLeaseInfo?
```

Who holds a lease, or nil when it is free.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `kind` | `string` |  |
| `actor` | `FablexActorRef` | optional |
| `key` | `string` | optional |

**Returns:** `FablexLeaseInfo?`

```lua
local holder = fablex.leases.check("actor_control", "4242")
if holder and not holder.mine then
  fablex.log.info(holder.holder .. " is using this actor: " .. holder.tag)
end
```

## `fablex.leases.register_kind`

```text
fablex.leases.register_kind(name) -> full_name: string
```

Registers lease kind `<this mod id>:<name>` so other mods can acquire it too.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `name` | `string` | lowercase letters, digits, `_` and `.` |

**Returns:** `string` full_name

**Errors:** Raises an error for a name with characters other than lowercase letters, digits, `_` and `.`, or another mod's prefix.

```lua
local kind = fablex.leases.register_kind("mount")   -- "<your mod id>:mount"
```

## `fablex.leases.available`

```text
fablex.leases.available(kind) -> boolean
```

False for `ai_pause` / `equipment_hide` when their effect is not live on this game build.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `kind` | `string` |  |

**Returns:** `boolean`

```lua
if fablex.leases.available("ai_pause") then
  local pause = fablex.leases.acquire{ kind = "ai_pause", actor = "4242", tag = "conversation" }
end
```

## `fablex.leases.mine`

```text
fablex.leases.mine() -> FablexLeaseInfo[]
```

Every lease this mod holds.

**Returns:** `FablexLeaseInfo[]`

```lua
for _, l in ipairs(fablex.leases.mine()) do
  fablex.log.debug(l.kind .. " " .. tostring(l.actor))
end
```

## Types

### `FablexLeaseSpec`

What to lease. `kind` is built-in (`actor_control`, `camera`, `input`, `time_scale`, `ai_pause`, `equipment_hide`) or `<mod_id>:<name>`.

| Field | Type | Notes |
| :--- | :--- | :--- |
| `kind` | `string` |  |
| `actor` | `FablexActorRef` | may be nil; needed by actor kinds; leave out for `camera`, `input`, `time_scale` |
| `key` | `string` | may be nil; sub-key; for `equipment_hide`, the slot name |
| `priority` | `"low"\|"normal"\|"high"` | may be nil; higher takes the lease from lower (default normal) |
| `tag` | `string` | may be nil; what you are doing, shown to refused mods (at most 64 bytes) |
| `intent` | `"cosmetic"\|"gameplay"\|"scene"` | may be nil; required by `equipment_hide` |
| `on_release` | `fun(ev: FablexLeaseEvent)` | may be nil; runs when the lease is taken away (not when you release it) |

### `FablexLease`

A held lease. `local l <close> = fablex.leases.acquire{...}` releases it at the end of the block.

| Field | Type | Notes |
| :--- | :--- | :--- |
| `token` | `integer` |  |
| `kind` | `string` |  |
| `actor` | `string?` | may be nil; persistent actor ID |
| `key` | `string?` | may be nil |
| `tag` | `string` |  |
| `priority` | `string` |  |
| `release` | `fun(self: FablexLease): boolean` |  |
| `held` | `fun(self: FablexLease): boolean` |  |

### `FablexLeaseRefusal`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `reason` | `"held"\|"unsupported"\|"effect_failed"` |  |
| `message` | `string` |  |
| `holder` | `string?` | may be nil; for `held` |
| `tag` | `string?` | may be nil; for `held` |
| `priority` | `string?` | may be nil; for `held` |
| `capability` | `string?` | may be nil; for `unsupported` |

### `FablexLeaseInfo`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `token` | `integer` |  |
| `kind` | `string` |  |
| `actor` | `string?` | may be nil; persistent actor ID |
| `key` | `string?` | may be nil |
| `holder` | `string` | mod ID |
| `tag` | `string` |  |
| `priority` | `string` |  |
| `intent` | `string?` | may be nil |
| `mine` | `boolean` |  |

### `FablexActorRef`

`integer|string|FablexActorFacts|{handle?: integer, id?: integer|string, persistent_id?: integer|string}`
