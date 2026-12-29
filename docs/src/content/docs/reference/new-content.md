---
title: "New items and files (experimental)"
description: How mods add new items and new files next to the game's own, with namespaced IDs, stable engine numbers and conflict reports.
---

A mod can **add** things to the game as well as replace them, for example a new sword next to the originals, with its own mesh and icon. FableExt handles the parts that every such mod needs, so that frameworks don't each invent their own:

- **New files** in a per-mod folder, so two mods can never ship the same new file.
- **Content records** with IDs of the form `<mod_id>:<name>`, so two mods can never declare the same item.
- **Stable engine numbers** for those IDs, so reordering or adding mods never breaks a save.
- **Conflict reports** in `fablex check`, which MO2 and Vortex show.

:::caution[Experimental: not in Fable yet]
Until we have mapped the game's item table, new items are checked, listed by `fablex.content` and created in the mock game (`fablex run`), but not in the real game. Capability `content.items` is off there and the runtime logs `FX-I247`. Creating them needs a new version of FableExt, so don't build a mod for launch on them (see [Experimental features](/reference/experimental/)).
:::

## Mod layout

```text
my_mod/
  manifest.json
  content/
    items.json          # one or more files, any names
  new_assets/
    meshes/flame_sword.modelbin
    ui/flame_sword_icon.dds
  assets/               # replacements of existing files, as before
```

- Every file in `new_assets/` mounts at `fablex_content/<mod_id>/<path>`. Only your mod can put files there.
- `assets/` keeps its meaning: it replaces a file the game (or another mod) already has.

## Content records

```json
{
  "$schema": "https://fablex.dev/schemas/content.schema.json",
  "items": [
    {
      "id": "flame_sword",
      "template": "fable:iron_sword",
      "name": "Flame Sword",
      "assets": {
        "mesh": "meshes/flame_sword.modelbin",
        "icon": "ui/flame_sword_icon.dds"
      },
      "ext": { "loot/tier": 3 }
    }
  ]
}
```

| Field | Meaning |
| :--- | :--- |
| `id` | The name. Core adds your `mod_id`, so this one is `my_mod:flame_sword`. You may write the full ID, but only in your own namespace (`FX-E241`). |
| `template` | The existing item the game copies to make the new one: `fable:<name>` for a base-game item, a bare name for another of your items, `<mod_id>:<name>` for an item of a mod you depend on. Templates may chain; cycles are refused (`FX-E242`). |
| `name` | Display name (up to 128 characters). |
| `assets` | Role to file. `path` is your own `new_assets/path`, `<mod_id>:path` is another mod's new file (needs a dependency), `fable:path` is a file the game ships. Roles are lowercase words such as `mesh`, `icon`, `texture_diffuse`. |
| `ext` | Data for frameworks, keyed `<framework>/<key>`. Start the key with your framework's `mod_id` so two frameworks never share a key; in this example `loot` is the `mod_id` of a loot framework. Core stores it and never reads it. |

The schema is [`content.schema.json`](/schemas/content.schema.json). A bad record is skipped with an error naming the file; the rest of the mod still loads.

### Adding data to another mod's item

A framework (loot tables, shops, crafting) reads `ext` keys, which begin with its own `mod_id` (here `shop_prices`). To tag another mod's item, depend on that mod and use `extend`:

```json
{
  "extend": [
    { "id": "my_mod:flame_sword", "ext": { "shop_prices/price": 250 } }
  ]
}
```

If two mods set the same key on the same item, the later one in the load order wins and `fablex check` reports `FX-W243` with both mod names.

## Replacing another mod's new file

A retexture of someone else's new sword is an ordinary `assets/` file at the new file's path:

```text
my_retexture/assets/fablex_content/my_mod/ui/flame_sword_icon.dds
```

`fablex check` reports `FX-W244` so the player sees which mod wins. Add the original mod to your `dependencies` so yours loads after it. Putting a file under another mod's folder that it does not ship is refused (`FX-E241`).

## Engine numbers (the ID ledger)

The game names content by engine numbers, while mods and saves use full namespaced IDs:

1. **Frozen ID grammar.** Every ID has the form `<mod_id>:<name>` (base-game content uses `fable:<name>`), up to 128 bytes total: lowercase ASCII letters, digits, `_` and `-` in the namespace, plus `.` and `/` in the name, starting with a letter or digit. A mod may only declare IDs in its own namespace (`FX-E241`).
2. **Unique across kinds.** A full ID is unique across every content kind (items, world flags, and future kinds). The ledger stores the kind beside the ID, so functions that take an ID don't need a separate kind argument.
3. **Engine numbers stay internal.** Only the ledger and the bridge use engine numbers. Co-saves, parked data, patches, settings, and cross-mod messages always store full namespaced IDs, and no stable Lua or native API returns a raw content number.

FableExt picks each new item's number from its full ID (a hash into a range reserved for mod content), so the same ID gets the same number on every PC and in any load order. A collision moves to the next free number and is written to `FableExtMods/_runtime/content_ids.json`, so a number never changes once given.

- Numbers of uninstalled mods stay reserved, so an old save never sees a different item in their place.
- Each co-save records the numbers its save uses. Loading a save made with different numbers (another PC, a deleted ledger) logs `FX-W245`. Keep `content_ids.json` with your saves.

## Reading content from scripts

[`fablex.content`](/reference/lua/content/) lists every record, read-only:

```lua
for _, id in ipairs(fablex.content.list({ ext = "loot/tier" })) do
  local tier = fablex.content.ext(id, "loot/tier")
  fablex.log.info(id .. " is loot tier " .. tostring(tier))
end
```

New items work everywhere item IDs do, for example `fablex.inventory.add_item("my_mod:flame_sword", 1)`, once `fablex.content.is_available()` is true.

## What FableExt leaves to other mods

Stats, prices, shop stock, loot tables and crafting recipes are gameplay design. They belong in framework mods that read `ext` keys. Those can change with the game without affecting FableExt's [stability promise](/reference/stability/).

## Codes

`FX-E240` to `FX-W244` come from `fablex check`; `FX-W245`, `FX-E246` and `FX-I247` from the runtime log. See the [error code catalog](/reference/error-codes/).
