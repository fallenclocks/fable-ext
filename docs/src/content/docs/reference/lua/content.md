---
title: "fablex.content"
description: "Lua API reference for fablex.content."
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

**Stability:** Experimental.

:::caution[Not in Fable yet]
These functions only have a full effect in the mock game. The part that talks to Fable isn't written yet, so a mod for launch shouldn't depend on them. Names, arguments and return values may change. See [Experimental features](/reference/experimental/).
:::

New items that mods declare in `content/*.json`, read-only. A framework mod uses `list{ext = ...}` to find the records carrying its keys. See [New items and files](/reference/new-content/).

## `fablex.content.is_available`

```text
fablex.content.is_available() -> boolean
```

Whether new items are created in the running game build (capability content.items).

**Returns:** `boolean`

```lua
if not fablex.content.is_available() then
  fablex.log.info("new items are declared but not created on this game build yet")
end
```

## `fablex.content.get`

```text
fablex.content.get(id) -> record: FablexContentRecord|nil
```

The record with this full ID, or nil.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` |  |

**Returns:** `FablexContentRecord|nil` record

**Errors:** Raises an error when `id` is not a string. An unknown ID returns nil.

```lua
local sword = fablex.content.get("my_mod:flame_sword")
if sword then fablex.log.info(sword.name or sword.id) end
```

## `fablex.content.list`

```text
fablex.content.list(filter?) -> string[]
```

Full IDs of loaded records, templates before the records that copy them. Filter keys: kind, mod, ext (records that carry that ext key).

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `filter` | `{kind?: string, mod?: string, ext?: string}` | optional |

**Returns:** `string[]`

**Errors:** Raises an error for a filter that is not a table, or an unknown filter key.

```lua
for _, id in ipairs(fablex.content.list({ ext = "loot/tier" })) do
  fablex.log.info(id .. " tier " .. tostring(fablex.content.ext(id, "loot/tier")))
end
```

## `fablex.content.ext`

```text
fablex.content.ext(id, key) -> any
```

One ext value of a record, or nil.

| Argument | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` |  |
| `key` | `string` |  |

**Returns:** `any`

**Errors:** Raises an error when `id` or `key` is not a string.

```lua
local tier = fablex.content.ext("my_mod:flame_sword", "loot/tier") or 1
```

## Types

### `FablexContentRecord`

| Field | Type | Notes |
| :--- | :--- | :--- |
| `id` | `string` | Full ID, "<mod_id>:<name>". |
| `kind` | `string` | What the record adds ("item"). |
| `mod` | `string` | Mod that declared it. |
| `template` | `string` | Full ID of the item it copies. |
| `name` | `string` | may be nil; Display name, if set. |
| `created` | `boolean` | Whether the game created it (false until the item table is mapped). |
| `assets` | `table<string, string>` | Asset role to virtual path. |
| `ext` | `table<string, any>` | Framework data, keyed "<framework>/<key>". |
