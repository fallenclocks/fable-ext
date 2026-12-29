# Flame Sword (`new-item`)

Adds a new sword to the game and gives you one. The original iron sword stays as it is. This is the
finished mod from [Add a new item](https://fablex.dev/cookbook/add-a-new-item/).

## Quick check in the mock game

Run the commands from the folder that contains `examples/`. [How to get `fablex`](../README.md#get-the-tools).

```bash
fablex run examples/new-item
```

```text
Declared Flame Sword (copies fable:iron_sword, loot tier 3)
Gave the player a Flame Sword (now 1)
```

## In the real game

New items start working in the real game once its item table is mapped. Until then the sword isn't
created, and the script logs a warning. [New items and files](https://fablex.dev/reference/new-content/) explains what that depends
on. When it's ready, try the mod with:

```bash
fablex dev examples/new-item --game "C:/Program Files (x86)/Steam/steamapps/common/Fable"
```

## Files

- [`content/items.json`](./content/items.json) describes the sword: the item it copies, its name and
  its icon. `ext` holds extra values that other mods can read, here a loot tier.
- [`new_assets/ui/flame_sword_icon.svg`](./new_assets/ui/flame_sword_icon.svg) is the icon.
- [`scripts/init.lua`](./scripts/init.lua) gives you the sword each time a save loads.

The full item ID is `flame-sword:flame_sword`. The part before the colon is the `mod_id` in
`manifest.json`, so change it when you make your own item.
