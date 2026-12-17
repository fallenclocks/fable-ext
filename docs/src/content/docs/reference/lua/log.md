---
title: "fablex.log"
description: "Lua API reference for fablex.log."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Stable from launch (game-independent surface; see the [stability policy](/reference/stability/)).

Writes to this mod's log. Lines go to `FableExtMods/_runtime/logs/`, the in-game console and `fablex run` output, tagged with your mod ID.

## `fablex.log.trace`

```text
fablex.log.trace(message)
```

Writes a trace line to this mod's log (`[mod_id]` is added for you).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `message` | `string` |  |

```lua
fablex.log.trace("entering the shop handler")
```

## `fablex.log.debug`

```text
fablex.log.debug(message)
```

Writes a debug line to this mod's log.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `message` | `string` |  |

```lua
fablex.log.debug("cache rebuilt")
```

## `fablex.log.info`

```text
fablex.log.info(message)
```

Writes an info line to this mod's log. `fablex run` prints these.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `message` | `string` |  |

```lua
fablex.log.info("mod loaded")
```

## `fablex.log.warn`

```text
fablex.log.warn(message)
```

Writes a warning to this mod's log.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `message` | `string` |  |

```lua
fablex.log.warn("setting out of range; using the default")
```

## `fablex.log.error`

```text
fablex.log.error(message)
```

Writes an error to this mod's log. Does not stop the script; use `error()` for that.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `message` | `string` |  |

```lua
fablex.log.error("could not find the quest; skipping")
```
