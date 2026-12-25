---
title: "Replace a body mesh in Fable (preview)"
description: Preview recipe for shipping a replacement body or character mesh as a Tier 1 virtual asset override. Details will change once the game is out.
---

:::caution[Preview: this page will change]
Runtime mesh replacement is still being built (tracked as [issue #23](https://github.com/fallenclocks/fable-ext/issues/23)). This recipe describes only what exists today: **Tier 1 virtual asset overrides** and the packaging rules around them. The file layout, asset formats, and any runtime hooks may change once the game is out and its assets can be inspected. Treat everything here as a sketch, not a contract.
:::

A body replacer swaps a character's model file for yours. In FableExt the mechanism is the same as any other whole-file replacement: you ship the new file under `assets/` at the same virtual path as the original, and FableExt's virtual file system presents your file to the game in its place. No code is required.

## 1. Find the virtual path

Virtual paths mirror the game's own `Media/...` layout. Work out the path of the model you want to replace from the game's own data, then confirm your file is a well-formed asset with the CLI:

```bash
fablex inspect path/to/your_model.modelbin
```

The CLI verifies headers of ForzaTech binary assets (`.modelbin`, `.swatchbin`, `.bxml` and others). A corrupt or mislabeled file is reported as [`FX-E203`](/reference/error-codes/) by `fablex check`. For a model, `fablex mesh info` shows the blob table and `fablex mesh check` runs the mesh lint rules (see [Mesh tools](/reference/mesh-tools/)). To make the mesh, follow the [glTF conventions](/architecture/gltf-conventions/) and build it with `fablex mesh build` or the [Blender add-on](/reference/blender-addon/).

:::note
This page deliberately does not list game file names. Take the exact virtual path from your own copy of the game or from a documented community source, not from this guide.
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

Two body replacers cannot both own the same file. Declare the path in `exclusive_paths` if you require sole ownership; a collision is reported as `FX-E209`. If you leave it unclaimed, the later mod in load order wins. Remember that a whole-file override also discards earlier `.patch.json` edits to the same target (`FX-E210`), so keep data patches and mesh replacements on separate files.

```bash
fablex check ./FableExtMods
```

## 4. Materials and morphs

Your replacement may need matching material and texture files, shipped the same way under `assets/`. Morph weights and wardrobe slots exist in the character domain, but that RPG domain API is parked (issue #12) and is not the launch path. Per-actor bodies exist on the mock (see section 5 and [Character data](/reference/character-data/)), and so do morph channels (see [Smooth body morphing](/cookbook/smooth-body-morphing/)). Attachments are still planned in [Character Extension Points](/architecture/character-extension-points/). Do not build a body replacer on `fablex.domains.character`; the existing [RPG recipes](/cookbook/rpg-recipes/) page documents it as `0.x-experimental` only.

## 5. Per-actor bodies (works on the mock only)

Whole-file replacement changes every actor that uses the file. To give different actors different bodies, ship a **body package** instead: declare a body family and package in `character/bodies.json`, keep the mesh outside `assets/`, and add distribution rules or call `fablex.bodies.assign` from Lua. FableExt serves each package at its own path, picks a package per actor when its model is ready, and keeps the vanilla body when the outfit does not fit (`FX-W604`).

This runs in `fablex check`, `fablex run` and the mock today. On the real game it waits for the `bodies.assign` capability; until then assignments are stored and reported as `"not_applied_yet"`. Full format and rules: [Character data](/reference/character-data/).

```bash
fablex check ./FableExtMods --explain-template guard
```

## 6. Packaging and content rules

Package for Nexus following [Publish your mod on Nexus](/getting-started/mo2-and-nexus/). If your mod contains adult content, you must follow Nexus Mods' rules for adult content: tag it correctly according to Nexus's current adult content policy, and do not publish it where it does not belong. Check those rules before uploading. See [Rules for mods built on these hooks](/architecture/character-extension-points/#rules-for-mods-built-on-these-hooks) for a summary.

## What to expect next

- Real asset paths and format notes once the game can be inspected.
- Per-actor body packages on the real game, once `bodies.assign` is mapped.
- A tested end-to-end example.

Until then, treat a body replacer as a Tier 1 file override and nothing more.
