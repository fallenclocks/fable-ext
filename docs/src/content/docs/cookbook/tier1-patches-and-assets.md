---
title: "Patches and replaced files (Tier 1)"
description: Make a Fable mod without code. Replace whole game files, or change single values with patches that work together with other mods.
---

A Tier 1 mod has **no code**. It can do two things, alone or together:

- **Replace a whole file**, such as a texture or a model, by putting yours in `assets/`.
- **Change single values** in a game data file, such as a price, with a patch in `patches/`.

Use a patch for data whenever you can, because two mods can patch the same file but only one can replace it. If you have not made a patch yet, start with [Your first data mod](/tutorials/first-data-mod/).

## Replace a file (`assets/`)

Put your file in `assets/`, under the same path that the game uses:

```text
hero_cloak_retexture/
├── manifest.json
└── assets/
    └── Media/
        └── Characters/
            └── Hero/
                └── cloak_diffuse.swatchbin
```

The game can't load a `.png`, so turn your picture into a `.swatchbin` first. [Your first texture swap](/tutorials/first-texture-swap/) shows how.

Set `"tiers": { "assets": true }` in `manifest.json`. If your mod breaks when another mod replaces the same file, list the file in `"exclusive_paths"`. Players then get an error (`FX-E209`) that tells them about the conflict.

> **A replaced file and a patch for the same file:** the load order decides. A patch from a later mod is applied to the replaced file, so both work. A file from a later mod replaces everything before it, so earlier patches are lost, and the log warns with `FX-E210`.

## Change values with a patch (`patches/*.patch.json`)

A patch can change a file that another mod ships, or one of the game's own `.bxml`, `.xml` and `.str` files. For how FableExt finds the game's file, see [Where a patch gets its original](/architecture/runtime-asset-serving/#where-a-patch-gets-its-original). If a patch does nothing, the log says why: `FX-W217` when there is no usable original, `FX-W218` when the patch does not fit the game's current file. You can see both without starting the game: `fablex check . --game "<game folder>"`. Values in a `.slt` database can be patched too when the player switches on [`[database] live_patches`](/architecture/runtime-asset-serving/#patching-a-database-the-game-has-open).

The `path` names the entry by its ID, as in `Items/Weapon[@id='sword_iron']`. You can't say "the third weapon" (`Items/Weapon[3]`), because a game update that adds a weapon would make it a different one:

```json
{
  "schema_version": 1,
  "target": "Media/Data/Items.bxml",
  "description": "Rebalance iron sword damage and add an enchanted variant.",
  "operations": [
    {
      "op": "multiply",
      "path": "Items/Weapon[@id='sword_iron']/@base_damage",
      "value": 1.25,
      "value_type": "f32",
      "comment": "Increase iron sword damage by 25%"
    },
    {
      "op": "clamp",
      "path": "Items/Weapon[@id='sword_iron']/@base_damage",
      "min": 10.0,
      "max": 250.0
    },
    {
      "op": "upsert",
      "path": "Items",
      "value": {
        "tag": "Weapon",
        "attrs": {
          "id": "sword_oakvale_runed",
          "base_damage": 42.0,
          "is_legendary": true
        },
        "children": []
      },
      "when": {
        "mod_not_loaded": "oakvale_overhaul"
      }
    }
  ]
}
```

### XML files in plain text

The game's `.xml` files can hold binary XML or plain text. You write the same patch for both. In a plain-text file, some values can stand between two tags instead of in an attribute. Use `@_text` for those:

```xml
<Items>
    <Weapon id="sword_iron" base_damage="20">
        <Price>120</Price>
    </Weapon>
</Items>
```

```json
{
  "op": "multiply",
  "path": "Items/Weapon[@id='sword_iron']/Price/@_text",
  "value": 2
}
```

FableExt changes only that value. Comments, spacing and everything else in the file stay as they were.

A few things in a plain-text file can't be patched:

- A name with a colon in it, such as `ui:Button`.
- Text that shares its element with other elements, or that a comment splits in two.
- A file with a mistake in it, such as a missing end tag, or with its own `<!ENTITY>` declarations. The log gives the reason and the line (`FX-W217`).

### What a patch can do

| Operation | What it needs | When several mods change the same value |
| :--- | :--- | :--- |
| `set` | `scalarOrVec3` | Replaces the value. The mod that loads last wins, with a note (`FX-E205`), or an error (`FX-E209`) if one says `exclusive: true` |
| `set_if_default` | `scalarOrVec3` | Replaces the value only if no other mod uses `set` on it (requires `"patch.set_if_default"` in `manifest.json` `required_capabilities`) |
| `add`, `multiply` | `numericOrVec3` | **They combine**, in any load order: `(value + all adds) * all multipliers` |
| `clamp` | `min` and/or `max` (no `value`) | Keeps the result inside every mod's limits, after adding and multiplying. If the limits contradict each other, the minimum wins |
| `append`, `prepend`, `insert_before`, `insert_after`, `upsert` | `dataNode` (`{ tag, attrs, children }`) | New entries are added before values are changed. `upsert` on an entry that exists sets its values instead |
| `merge_attrs` | Non-empty `attrMap` | Works like a `set` for each value |
| `remove` | *(no payload)* | Removing an entry comes first, and other mods' changes to it are reported (`FX-E216`). Removing one value works like a `set` |

### When an entry is missing, or there are several

- `expect_matches` (default `1`) and `on_missing` (`"error" | "warn" | "skip"`, default `"error"`): how many entries the path should find, and what to do when it finds none. By default, finding none is an error (`FX-E214`).
- `allow_multi_match` (default `false`): finding more than one entry is an error (`FX-E215`). Set it to `true` to change them all.
- `value_type` (`i32 | f32 | bool | vec3 | string | hash`): the kind of value, such as a whole number (`i32`) or a decimal number (`f32`). A value of another kind is an error (`FX-E202`).
- `when`: apply the change only under a condition: `mod_loaded`, `mod_not_loaded`, `build_gte`, `config`, `attr_equals`, `all`, `any`, and `not`.

### Let players change a patch

A patch can read your mod's own settings, so players can change a number in the settings menu and don't have to edit the patch:

```json
{
  "schema_version": 1,
  "target": "Media/Data/Economy.bxml",
  "operations": [
    {
      "op": "multiply",
      "path": "Economy/Bounty[@id='guild']/@reward",
      "value": 1.5,
      "value_from_config": "bounties.multiplier",
      "value_type": "f32",
      "when": {
        "config": { "key": "bounties.enabled", "equals": true }
      }
    }
  ]
}
```

- `value_from_config` is a dotted key in `config.defaults.toml` that the player can override in `_config/<mod_id>.toml`. It works with `set`, `set_if_default`, `add` and `multiply`. `value` is used when the key is missing.
- `when.config` takes a `key` and either `equals` or `not_equals`. With neither, it passes when the setting is "on".

The `guild-hud-toolkit` mod in the [example gallery](/examples/gallery/) uses both.
