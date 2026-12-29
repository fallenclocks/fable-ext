---
title: "Add a new item (experimental)"
description: Add a brand-new sword next to the game's own, give it a new icon, tag it for loot frameworks, and hand one to the player from Lua.
---

:::caution[Experimental: not in Fable yet]
New items work in the mock game only. In Fable, FableExt reads your item and doesn't create it, so don't build a mod for launch on this recipe. See [Experimental features](/reference/experimental/).
:::

This recipe builds the [Flame Sword example](https://github.com/fallenclocks/fable-ext/tree/main/examples/new-item), a new item that copies the iron sword, has its own icon, and is given to the player when the world loads. The file format is described in [New items and files](/reference/new-content/).

## 1. The manifest

```json
{
  "schema_version": 1,
  "mod_id": "flame-sword",
  "name": "Flame Sword",
  "version": "0.1.0",
  "author": "You",
  "tiers": { "scripts": ["scripts/init.lua"] }
}
```

Your `mod_id` becomes the namespace of every item you add, so keep it lowercase.

## 2. Declare the item

`content/items.json`:

```json
{
  "items": [
    {
      "id": "flame_sword",
      "template": "fable:iron_sword",
      "name": "Flame Sword",
      "assets": { "icon": "ui/flame_sword_icon.svg" },
      "ext": { "loot/tier": 3 }
    }
  ]
}
```

- The full ID is `flame-sword:flame_sword`.
- `template` is the item the game copies, so the new sword behaves like an iron sword until a framework changes it.
- `ext` is for frameworks. Start each key with your framework's `mod_id`. Here `loot` is the `mod_id` of a loot framework, so its key is `loot/tier`. FableExt itself ignores the value, and the loot mod reads it.

## 3. Add the new file

Put the icon at `new_assets/ui/flame_sword_icon.svg`. It mounts at `fablex_content/flame-sword/ui/flame_sword_icon.svg`, a folder only this mod can use. A real sword also has a mesh: build it with [`fablex mesh build`](/reference/mesh-tools/) into `new_assets/meshes/` and add `"mesh": "meshes/flame_sword.modelbin"`.

## 4. Give it to the player

`scripts/init.lua`:

```lua
local SWORD = "flame-sword:flame_sword"

local sword = fablex.content.get(SWORD)
if sword then
  fablex.log.info(("Declared %s (copies %s)"):format(sword.name, sword.template))
else
  -- FableExt leaves the item out when the game has no iron sword to copy.
  fablex.log.warn("The Flame Sword was not created on this game build")
end

function on_world_ready()
  if not sword then
    return
  end
  if not (fablex.content.is_available() and fablex.inventory.is_available()) then
    fablex.log.warn("New items are not created on this game build yet")
    return
  end
  fablex.inventory.add_item(SWORD, 1)
end
```

## 5. Check and run

```sh
fablex check path/to/FableExtMods
fablex run examples/new-item
```

`fablex run` prints `item flame-sword:flame_sword (copies fable:iron_sword, "Flame Sword")` and the script's log lines. `fablex check` tells you about a typo in the template (`FX-E242`), an ID in someone else's namespace (`FX-E241`), or two mods setting the same `ext` key (`FX-W243`), and how to fix each one.

## Building on another mod's item

To make an ice sword that copies the flame sword, depend on `flame-sword` in your manifest and write `"template": "flame-sword:flame_sword"`. To only tag it for your shop framework, use `extend` instead of a new item:

```json
{ "extend": [ { "id": "flame-sword:flame_sword", "ext": { "shop_prices/price": 250 } } ] }
```
