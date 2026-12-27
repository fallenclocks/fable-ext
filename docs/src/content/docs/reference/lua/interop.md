---
title: "fablex.interop"
description: "Lua API reference for fablex.interop."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Stable from launch, because it doesn't depend on the game (see the [stability policy](/reference/stability/)).

Versioned interfaces that framework mods publish and other mods call. See [Expose a framework API](/cookbook/expose-a-framework-api/).

## `fablex.interop.provide`

```text
fablex.interop.provide(name, version, handlers) -> full_name: string
```

Publishes interface `<this mod id>/<name>`. Only valid while this mod's scripts load. Declare it in the manifest's `provides` table so other mods can require it. Each handler receives one JSON-like argument and returns one JSON-like result.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `name` | `string` | short interface name, e.g. "bodies" |
| `version` | `string` | semver, e.g. "1.2.0" |
| `handlers` | `table<string, fun(args: FablexJsonValue): FablexJsonValue>` |  |

**Returns:** `string` full_name ("<mod id>/<name>")

**Errors:** Raises an error when called after the mod's scripts have loaded, for an invalid name or version, or when the interface is already provided.

```lua
fablex.interop.provide("weather", "1.0.0", {
  current = function(args)
    return { kind = "rain" }
  end,
})
```

## `fablex.interop.call`

```text
fablex.interop.call(full_name, method, args?) -> result: FablexJsonValue?, error: string?
```

Calls `method` on interface `full_name` ("<mod id>/<name>") of another mod, or of this mod's own native plugin. The game waits until the call returns.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `full_name` | `string` |  |
| `method` | `string` |  |
| `args` | `FablexJsonValue` | optional |

**Returns:** `FablexJsonValue?` result, `string?` error

```lua
local result, err = fablex.interop.call("example_framework/greetings", "hello", { name = "Hero" })
if err then fablex.log.warn(err) end
```

## `fablex.interop.version`

```text
fablex.interop.version(full_name) -> string?
```

The version a provider published for `full_name`, or nil when nobody provides it.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `full_name` | `string` |  |

**Returns:** `string?`

```lua
local v = fablex.interop.version("example_framework/greetings")
```

## `fablex.interop.get`

```text
fablex.interop.get(full_name, requirement?) -> proxy: table<string, fun(...): FablexJsonValue?, string?>?, error: string?
```

Returns a proxy whose fields are the interface's methods: `api.method(args)` or `api:method(args)`. Each call returns `result` or `nil, error`.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `full_name` | `string` |  |
| `requirement` | `string` | optional; semver requirement, e.g. "^1.2" |

**Returns:** `table<string, fun(...): FablexJsonValue?, string?>?` proxy, `string?` error

```lua
local api, err = fablex.interop.get("example_framework/greetings", "^1.0")
if api then
  local reply = api.hello({ name = "Hero" })
end
```

## Types

### `FablexJsonValue`

`FablexJsonScalar|FablexJsonValue[]|table<string, FablexJsonValue>`
