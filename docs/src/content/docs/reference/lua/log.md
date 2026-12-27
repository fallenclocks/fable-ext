---
title: "fablex.log"
description: "Lua API reference for fablex.log."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Stable from launch, because it doesn't depend on the game (see the [stability policy](/reference/stability/)).

Writes to this mod's log. Lines go to `FableExtMods/_runtime/logs/`, the in-game console and `fablex run` output, tagged with your mod ID.

## `fablex.log.trace`

```text
fablex.log.trace(...)
```

Writes a trace line to this mod's log (`[mod_id]` is added for you). Takes any values, as `print` does: a space goes between them, and a table is written out with its contents.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `...` | `any` |  |

```lua
fablex.log.trace("entering the shop handler")
```

## `fablex.log.debug`

```text
fablex.log.debug(...)
```

Writes a debug line to this mod's log.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `...` | `any` |  |

```lua
fablex.log.debug("cache rebuilt")
```

## `fablex.log.info`

```text
fablex.log.info(...)
```

Writes an info line to this mod's log. `fablex run` prints these. `print` does the same.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `...` | `any` |  |

```lua
fablex.log.info("mod loaded")
```

## `fablex.log.warn`

```text
fablex.log.warn(...)
```

Writes a warning to this mod's log.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `...` | `any` |  |

```lua
fablex.log.warn("setting out of range; using the default")
```

## `fablex.log.error`

```text
fablex.log.error(...)
```

Writes an error to this mod's log. Does not stop the script; use `error()` for that.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `...` | `any` |  |

```lua
fablex.log.error("could not find the quest; skipping")
```
