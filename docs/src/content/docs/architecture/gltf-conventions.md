---
title: glTF conventions for meshes (preview)
description: How a glTF file must look for fablex mesh build, what goes in the sidecar data file, and which values are still guesses until the game is out.
---

:::caution[Preview]
These conventions are what `fablex mesh check` and `fablex mesh build` read today. We'll go over the values marked **guess** again in the first week, when we map the real game. The game's own byte layout is not known yet, so `build` can only write the `synthetic-v1` test layout for now.
:::

glTF 2.0 is the only format the mesh compiler reads. Any editor that writes glTF works, and the [Blender add-on](/reference/blender-addon/) applies these settings for you. FBX and OBJ are not supported, so export glTF from your editor.

## Files

| File | Holds | Shipped in the mod |
| :--- | :--- | :--- |
| `body.glb` (or `.gltf`) | Geometry, UVs, normals, tangents, skinning, morph targets, material names | No (source) |
| `body.fablex.json` | What glTF has no place for: target path, body family, material mapping, target skeleton ([schema](/schemas/mesh_sidecar.schema.json)) | No (source) |
| `assets/<target>` | The built `.modelbin` | Yes |
| `character/extra_bones.json` | Extra bones this mod adds to the skeleton, written by `build` ([schema](/schemas/extra_bones.schema.json)) | Yes |
| `character/bodies.json` | Body families and packages (see the character data reference) | Yes |

Facts about a body **family** (its bones, UV layout) are kept once in `character/bodies.json`. Facts about one **mesh** are in its sidecar. The compiler and the body registry read the same family ids.

## Space and units

- Right-handed, **+Y up**, +Z forward, in metres, as glTF defines it. Blender's exporter converts from its Z-up space when "+Y Up" is on (the default). The compiler converts to the game's space when it writes a game layout. **Guess:** the game's axes and scale.
- Apply all transforms before export (Object > Apply > All Transforms). A moved, rotated or scaled armature is a warning (`FX-E235`). Unskinned meshes have their node transform baked in, so they may be moved.

## Objects and LODs

- One glTF node per object. Its **name** is how findings point back at your object, so keep names stable.
- `Name_LOD0` … `Name_LOD7` are the levels of detail of `Name`. A name without a suffix is LOD 0. LOD 8 and above is an error (`FX-E235`). Every model needs LOD 0 and no gaps (`FX-E224`). **Guess:** how many LODs the game uses per asset class.
- All LODs use the same materials and a subset of the same bones (`FX-E225`).
- Faces are triangles. Other primitive modes are an error (`FX-E235`).

## Skeleton and skinning

- Rig to the **target skeleton**. Export it from the game file on your own machine with `fablex mesh export <file> --skeleton-only -o skeleton.glb` and point the sidecar's `skeleton` at it. Keep its bone names exactly as they are. A name that differs only by case is an error (`FX-E234`).
- Bones the target skeleton lacks are **extra bones**. Give them simple names (`tail_01`) and parent them to a skeleton bone. `fablex mesh build --mod <mod>` declares them as `<mod_id>:tail_01` in `character/extra_bones.json` and renames them in the built file, so you don't write the declarations yourself. An extra bone without a parent in the skeleton, or with characters other than letters, digits, `_`, `.` and `-`, cannot be declared (`FX-E234`).
- To use a bone another mod declares, name it with that mod's prefix (`tails:tail_01`). The other mod must be installed when you build.
- Every vertex of a skinned mesh has at least one bone weight (`FX-E221`), weights sum to one (`FX-E223`), and no vertex has more influences than the target allows (`FX-E222`; set `max_influences` in the sidecar, default 8). **Guess:** the game's influence limit.
- Export deform bones only. Control and IK bones are not part of the mesh.
- Blender writes vertices with no weights to a joint named `neutral_bone`. The compiler treats that as "no bone", so such vertices are reported as `FX-E221`.

## Attributes

| glTF attribute | Required | Notes |
| :--- | :--- | :--- |
| `POSITION` | yes | |
| `NORMAL` | yes | |
| `TANGENT` | when the mesh has UVs | Missing tangents: `FX-E228` |
| `TEXCOORD_0`, `TEXCOORD_1` | `TEXCOORD_0` yes | UV set order is kept. Missing: `FX-E227`. **Guess:** what the second set is for |
| `JOINTS_n` / `WEIGHTS_n` | skinned meshes | Any number of sets; all influences are read |
| `COLOR_n` | no | Not carried yet |

## Morph targets

Shape keys export as glTF morph targets. Their names come from `mesh.extras.targetNames`, which Blender writes. Position and normal offsets are kept, tangent offsets are not. Names are matched across parts, so use the same name for the same shape on every object. Decimated LODs usually lose their morphs, so only LOD 0 is expected to have them.

A shape key is driven in game by the [morph channel](/cookbook/smooth-body-morphing/) of the same name (`<mod_id>:<name>`, declared in some mod's `character/morphs.json`). Name the key after the channel, or map a plain name to it in the sidecar's `morphs`. With `--mod`, a key no installed mod's channel drives is a warning (`FX-E235`); without it, only the name's shape is checked. A key whose offsets are all zero is a warning and one with non-finite offsets an error (`FX-E231`).

## Materials

Each glTF material name maps to a game material in the sidecar's `materials` table. A part with no material is a warning (`FX-E235`). The game material decides the vertex layout the compiler writes (`FX-E226` when they do not fit). **Guess:** how material references are stored.

## Sidecar

```json
{
  "schema": 1,
  "target": "characters/hero/body.modelbin",
  "family": "my_bodies:standard",
  "materials": { "Skin": "characters/hero/skin.materialbin" },
  "morphs": { "Muscle": "my_bodies:muscle" },
  "skeleton": "../reference/hero.skeleton.glb",
  "max_influences": 4
}
```

| Field | Meaning |
| :--- | :--- |
| `target` | Path under the mod's `assets/` the built file goes to. Spell it like the game's file when you replace one. |
| `family` | Body family id from `character/bodies.json` (`<mod_id>:<name>`). |
| `fits` | Further families an outfit or attachment fits. |
| `slot` | Attachment slot (`<mod_id>:<slot>`) for skinned attachments. |
| `materials` | glTF material name to game material path. |
| `morphs` | Shape key (morph target) name to the morph channel that drives it. Keys already named like a channel need no entry. |
| `skeleton` | Target skeleton glTF, relative to the sidecar. Stays on your machine. |
| `reference` | Body family reference data (mapping run), relative to the sidecar. |
| `max_influences` | Influence limit per vertex. |

Unknown fields are an error, so you notice typos.

## What stays on your machine

Skeletons and meshes exported from game files are for your own reference only. Do not ship or share them, and do not put them in a repository. A mod ships only meshes you made and the declarations `build` writes.
