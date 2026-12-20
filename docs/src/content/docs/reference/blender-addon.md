---
title: Blender add-on (preview)
description: Export, check and build FableExt meshes from Blender with the FableExt Mesh Tools add-on, a thin front end for fablex mesh.
---

:::caution[Preview]
The add-on works end to end today with the `synthetic-v1` test layout and the practice character from `fablex mesh sample`. Building meshes the game loads needs the game's own layout, which is added after release.
:::

**FableExt Mesh Tools** is a small Blender add-on (Blender 4.5 or newer) that runs the [`fablex mesh`](/reference/mesh-tools/) commands for you. It never reads or writes `.modelbin` files itself: every check and conversion happens in `fablex`, so the add-on, the command line and CI always agree.

## Install

1. Install FableExt's tools so that `fablex` (or `fablex.exe`) is on your computer.
2. Download `fablex_mesh_tools-<version>.zip` from the [GitHub release](https://github.com/fallenclocks/fable-ext/releases) or the optional files on FableExt's Nexus page. It is its own download, never part of the runtime or SDK zips, and its version follows Blender rather than FableExt's. Then in Blender: **Edit > Preferences > Get Extensions > Install from Disk**.
3. In the add-on's preferences, set **fablex program** to the path of `fablex`, unless it is already on your `PATH`. The add-on checks the version and says plainly if `fablex` is missing or too old.

The add-on is licensed GPL-3.0-or-later, as Blender requires for add-ons. It only runs `fablex` as a separate program.

## The FableExt panel

Open the sidebar in the 3D viewport (`N`) and pick the **FableExt** tab.

| Setting | What it does |
| :--- | :--- |
| Mod folder | Your mod's folder (with `manifest.json`). Builds go to `assets/` inside it, and extra bones are declared there. |
| Game path | The path under `assets/` the mesh is built to, spelled like the game's file. |
| Body family | The family id from `character/bodies.json`. |
| Target skeleton | Set by **Load Skeleton**. |
| Reference data | Body family reference data, when you have it. |
| Max bones per vertex | The influence limit to check (0: the default). |
| Morph channels of | A mod ID. Shape keys with plain names (`Muscle`) then drive that mod's channel (`<mod_id>:muscle`); keys already named `<mod_id>:<name>` are left alone. See [Smooth body morphing](/cookbook/smooth-body-morphing/). |
| Export | Scene, active collection or selected objects. |
| Layout | Game layout, or `synthetic-v1` to test the pipeline. |

Materials map to game materials through a custom property: select the material, add a property named `fablex_material` with the game material path as its value.

### Buttons

- **Load Skeleton**: pick a game `.modelbin` (the add-on runs `fablex mesh export --skeleton-only` for you) or a skeleton `.glb`. The armature appears in the scene and becomes the target skeleton.
- **Limit and Normalize Weights**: keeps the strongest bone weights per vertex on the selected meshes and makes them add up to one.
- **Transfer Weights from Active**: select the meshes to weight, then the reference body last; copies its bone weights by nearest surface.
- **Generate LODs**: renames the active mesh `<name>_LOD0` and adds decimated `_LOD1` … copies.
- **Export and Check**: writes `<name>.glb` and its sidecar, runs `fablex mesh check`, and lists every finding. Click a finding to select the object it belongs to. Each object also keeps its findings in the `fablex_findings` custom property.
- **Build Mesh**: the same, then `fablex mesh build`. Nothing is written when a check fails. Extra bones are declared in the mod automatically. Build Mesh writes under `assets/`. For a body package, which lives outside `assets/`, build with `fablex mesh build --out bodies/<name>/body.modelbin` instead, or move the result there (see [Mesh tools](/reference/mesh-tools/)).

## Practise before the game is out

```bash
fablex mesh sample ./practice
```

Then in Blender: **Load Skeleton** on `practice/sample_body.modelbin`, model and weight a mesh to it, set the layout to `synthetic-v1`, and **Build Mesh**. `fablex mesh export` on the result shows what the game would get. The game cannot load the test layout, and `fablex check` reports it as `FX-E236` if a mod ships it.

## How it is tested

CI tests the add-on in headless Blender on Windows and Linux using reviewed patches of the oldest supported series and the latest series.

- Each scene is built by script (no `.blend` files or game assets): the practice skeleton loaded with **Load Skeleton**, a skinned torso with UVs, a material, a shape key and one extra bone, and LODs from **Generate LODs**.
- The clean scene must export and check with no findings, build with the test layout, declare `testmod:tail` in `character/extra_bones.json`, export back to glTF, and re-import with the same triangles, positions, bone names, weights and shape keys.
- One broken scene per lint rule must produce that rule's code on the right object. Rules a Blender export cannot trigger (for example invalid numbers, which Blender's exporter never writes) are covered by `cargo test`.

Run them yourself with `blender --background --factory-startup --python blender/tests/run_tests.py -- --fablex target/debug/fablex`, or with the `bpy` package from PyPI: `python blender/tests/run_tests.py --fablex target/debug/fablex`.

### Updating Blender in CI

1. With Python 3.12, run `python scripts/blender/fetch_blender.py --check-latest`. It checks the pinned series only. Exit 0 means both platforms match the pins. Exit 1 means the platforms agree but at least one pin differs from the latest release. Exit 2 means a listing failed, a build is missing, or the platforms disagree. Retry once both builds are available.
2. Review the official checksum file at `https://download.blender.org/release/BlenderX.Y/blender-X.Y.Z.sha256`. Update the patch and both x64 SHA-256 values in `scripts/blender/releases.toml`. Check for new series separately and keep the CI matrix and packaging conditions aligned when changing series.
3. Run the Blender CI tests on Windows and Linux. If a cached archive fails verification, delete its immutable cache entry in GitHub Actions and rerun the job.
