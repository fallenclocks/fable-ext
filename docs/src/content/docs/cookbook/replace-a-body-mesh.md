---
title: "Replace a body mesh in Fable (preview)"
description: Preview recipe for shipping a replacement body or character mesh as a Tier 1 virtual asset override. Details will change once the game is out.
---

:::caution[Preview: this page will change]
Runtime mesh replacement is still being built (tracked as [issue #23](https://github.com/fallenclocks/fable-ext/issues/23)). This recipe describes what exists today, which is **Tier 1 virtual asset overrides** and the packaging rules around them. The file layout, asset formats and any runtime hooks may change once the game is out and we can look at its assets.
:::

A body replacer swaps a character's model file for yours. It works like any other whole-file replacement. You ship the new file under `assets/` at the same virtual path as the original, and FableExt gives the game your file instead. You don't need any code.

## 1. Find the virtual path

Virtual paths mirror the game's own `Media/...` layout. Work out the path of the model you want to replace from the game's own data, then confirm your file is a well-formed asset with the CLI:

```bash
fablex inspect path/to/your_model.modelbin
```

The CLI verifies headers of ForzaTech binary assets (`.modelbin`, `.swatchbin`, `.bxml` and others). A corrupt or mislabeled file is reported as [`FX-E203`](/reference/error-codes/) by `fablex check`. For a model, `fablex mesh info` shows the blob table and `fablex mesh check` runs the mesh lint rules (see [Mesh tools](/reference/mesh-tools/)). To make the mesh, follow the [glTF conventions](/architecture/gltf-conventions/) and build it with `fablex mesh build` or the [Blender add-on](/reference/blender-addon/).

:::note
This page leaves out game file names on purpose. Take the exact virtual path from your own copy of the game or from a documented community source.
:::

## 2. Lay out the mod

```text
my_body_replacer/
├── manifest.json
└── assets/
    └── Media/
        └── <path to the model, mirroring the original>
```

Scaffold with `fablex new my_body_replacer --tier asset`, and set `"tiers": { "assets": true }` in `manifest.json`. See [Patches and replaced files](/cookbook/tier1-patches-and-assets/).

## 3. Avoid conflicts

Two body replacers can't both own the same file. If you need sole ownership, declare the path in `exclusive_paths`, and a collision is reported as `FX-E209`. If you don't, the later mod in load order wins. A whole-file override also discards earlier `.patch.json` edits to the same target (`FX-E210`), so keep data patches and mesh replacements on separate files.

```bash
fablex check ./FableExtMods
```

## 4. Materials and morphs

Your replacement may need matching material and texture files, which you ship the same way under `assets/`. Per-actor bodies (see section 5 and [Character data](/reference/character-data/)) and morph channels (see [Smooth body morphing](/cookbook/smooth-body-morphing/)) work in the mock game. Attachments are still planned in [Character extension points](/architecture/character-extension-points/). The older character domain also has morph weights and wardrobe slots, but it is parked (issue #12) and won't be part of the launch. Do not build a body replacer on `fablex.domains.character`, which the [RPG recipes](/cookbook/rpg-recipes/) page documents as `0.x-experimental` only.

## 5. Per-actor bodies (works on the mock only)

Whole-file replacement changes every actor that uses the file. To give different actors different bodies, ship a **body package** instead. Declare a body family and package in `character/bodies.json`, keep the mesh outside `assets/`, and add distribution rules or call `fablex.bodies.assign` from Lua. FableExt serves each package at its own path, picks a package for each actor when its model is ready, and keeps the vanilla body when the outfit does not fit (`FX-W604`).

This runs in `fablex check`, `fablex run` and the mock today. On the real game it waits for the `bodies.assign` capability. Until then, assignments are stored and reported as `"not_applied_yet"`. The full format and rules are in [Character data](/reference/character-data/).

```bash
fablex check ./FableExtMods --explain-template guard
```

## 6. Packaging and content rules

Package for Nexus following [Publish your mod on Nexus](/getting-started/mo2-and-nexus/). If your mod contains adult content, tag it as Nexus Mods' current adult content policy asks, and check those rules before you upload. See [Rules for mods built on these hooks](/architecture/character-extension-points/#rules-for-mods-built-on-these-hooks) for a summary.

## What to expect next

- Real asset paths and format notes once the game can be inspected.
- Per-actor body packages on the real game, once `bodies.assign` is mapped.
- A tested end-to-end example.

Until then, a body replacer is a Tier 1 file override.
