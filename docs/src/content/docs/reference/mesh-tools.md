---
title: Mesh tools (fablex mesh)
description: Inspect .modelbin files, survey a game folder safely, compare surveys across patches, lint meshes, and compile glTF into .modelbin.
---

`fablex mesh` is the command-line side of the mesh authoring pipeline. It answers "what is in this `.modelbin`" without Blender, gathers format statistics from a game install without copying anything out of it, checks meshes for the mistakes that usually only show up in game, and compiles glTF into `.modelbin` and back. The [Blender add-on](/reference/blender-addon/) runs these same commands.

:::note[Decoders come later]
Today the tools read the `'Grub'` bundle that wraps every `.modelbin`: its version, the blob table, blob versions and the metadata on each blob. Meshes, skeletons and morph targets are read by per-version decoders, which are added once the format is confirmed on real files. Until a decoder exists for a file's version, `mesh info` says `not_decoded` and the mesh lint rules have nothing to check. Nothing is guessed. The one decoder and writer that exist are for `synthetic-v1`, a test layout the game cannot load, so the whole pipeline can be tested now.
:::

## `fablex mesh info`

```bash
fablex mesh info body.modelbin
fablex mesh info body.modelbin --json
fablex mesh info Media/Packages/Characters.zip --entry Characters/body.modelbin
```

Prints the bundle version and byte order, then one line per blob: tag, version, size, its `Name` metadata if any, and the other metadata tags. Tags this tool does not know are marked with `?` and listed under `unknown_tags`.

With `--json` the output follows [`mesh_info.schema.json`](/schemas/mesh_info.schema.json). Once a decoder exists, the `decoded` object lists each mesh (name, LOD mask, vertex and triangle counts, vertex layout, material, UV sets, skinning, bounds), the skeleton (bones and parents) and morph target names.

## `fablex mesh survey`

```bash
fablex mesh survey "<game folder>" --label "game 1.0" --out survey-1.0.json
```

Walks a folder and the `.zip` archives in it, reads every `.modelbin` (add `--all-grub` to read every file that starts with `'Grub'` magic, such as materials), and counts:

- bundle versions and byte order;
- blob tags, with how often each appears, in how many bundles, and in which versions;
- metadata tags and their versions;
- blobs per bundle and bundle sizes, in buckets;
- read and parse failures by error code (`truncated`, `encrypted`, `bounds_overflow` and so on);
- decoder coverage, and once decoders exist, vertex layouts, bone counts and influences.

**What the report never holds:** file contents, names stored inside files, vertex data, or file paths. Paths appear only if you pass `--paths`, which makes the report specific to your install. Every key in the report is limited by [`mesh_survey.schema.json`](/schemas/mesh_survey.schema.json) to tags, version numbers, bucket names and error codes, and each list is capped at 257 entries, so even a crafted file cannot push data into it. Encrypted archive members are counted, never decrypted.

The report is deterministic: surveying the same folder twice gives the same bytes.

### Share a survey from your own install

This is how a tester helps add a decoder or confirms a game patch did not change the format:

1. Run the survey on your local install. The game files stay on your machine.

   ```bash
   fablex mesh survey "<game folder>" --label "<game> <version>" --out survey.json
   ```

2. Open `survey.json` and check it: it is plain JSON with counts only.
3. Paste it into the issue or thread that asked for it.

Do not attach game files, extracted assets, or `--paths` output to public issues.

## `fablex mesh survey-diff`

```bash
fablex mesh survey-diff survey-1.0.json survey-1.1.json
```

Lists every counter that changed between two reports, such as a blob version that appeared (`+`), disappeared (`-`) or changed count (`~`). Use it after a game patch to see whether model formats moved. `--json` prints the same list as JSON.

## `fablex mesh check`

```bash
fablex mesh check body.modelbin
fablex mesh check ./FableExtMods/my_body_mod
fablex mesh check ./FableExtMods --json
fablex mesh check body.modelbin --reference base_body.json --family base_body
```

Runs the mesh lint rules on one file (`.modelbin`, `.glb` or `.gltf`), one mod (a folder with `manifest.json`) or a whole mods folder. `fablex check` runs the same rules on every mod, so authors and CI get them without a second command. Findings use the usual diagnostic format and codes [`FX-E220` to `FX-E236`](/reference/error-codes/). For a glTF file the location ends in `#<object>` (or `#<bone>`), the name of the object to fix:

| Rule | Code |
| :--- | :--- |
| Vertex skinned to a bone the skeleton (or target skeleton) lacks | `FX-E220` |
| Skinned vertex with no bone influence | `FX-E221` |
| Too many bone influences on a vertex | `FX-E222` |
| Bone weights not summing to one | `FX-E223` |
| No LOD 0, or a gap in the LOD chain | `FX-E224` |
| LODs disagreeing on materials or bone set | `FX-E225` |
| Vertex layout not matching the bound material | `FX-E226` |
| Missing UV set | `FX-E227` |
| Missing tangents | `FX-E228` |
| Body family mismatch (bones, seam vertices) | `FX-E229` |
| Degenerate triangles | `FX-E230` |
| Non-finite values, bad indices, mismatched buffers | `FX-E231` |
| Bad bounding box | `FX-E232` |
| Path differing from another only by letter case | `FX-E233` |
| Extra bone that cannot be declared | `FX-E234` |
| glTF file breaking the [conventions](/architecture/gltf-conventions/) | `FX-E235` |
| Shipped mesh in the `synthetic-v1` test layout | `FX-E236` |

For glTF files, `--sidecar`, `--skeleton` and `--mod` say where the sidecar, the target skeleton and the mod are (by default the sidecar is `<name>.fablex.json` next to the file, and the skeleton comes from it). Without a target skeleton, bones are not checked against the character and a note says so.

`--reference` takes body family reference data (generated on your machine from the game's own body; the format will be documented with that step):

```json
{
  "family": "base_body",
  "bones": ["root", "spine", "head"],
  "seam_vertices": [[0.0, 1.2, 0.05]],
  "seam_tolerance": 0.001
}
```

The rules are written against an engine-neutral mesh model, so each one is tested on synthetic meshes today and starts working on real files as soon as a decoder for their version lands.

## `fablex mesh build`

```bash
fablex mesh build body.glb --mod ./FableExtMods/my_body_mod
fablex mesh build body.glb --out body.modelbin --layout synthetic-v1
fablex mesh build body.glb --mod ./FableExtMods/my_body_mod --json
```

Compiles a glTF file and its sidecar (see [glTF conventions](/architecture/gltf-conventions/)) into a `.modelbin`:

1. Runs every check above. On an error (or a warning with `--strict`) nothing is written.
2. Plans extra bones against the target skeleton, renames them to `<mod_id>:<bone>` and maps material names to game materials.
3. Writes the bytes with the chosen layout (`--layout`; by default the game's layout), decodes them again and compares every value with the input. A mismatch is an error, so a writer bug cannot reach a mod.
4. With `--mod`, writes to `<mod>/assets/<sidecar target>` (or `--out`; `-o` is the short form) and merges the extra bone declarations into `<mod>/character/extra_bones.json`: new bones are added, changed rest poses updated, and bones no mesh uses any more removed. The file is sorted, so rebuilding changes nothing when nothing changed.

Body packages are the exception to `assets/`: their meshes live outside it (see [Character data](/reference/character-data/)). For a body package, build with `--out` so the file lands where `character/bodies.json` points:

```bash
fablex mesh build body.glb --mod ./FableExtMods/my_body_mod \
  --out ./FableExtMods/my_body_mod/bodies/athletic/body.modelbin
```

`--json` prints `{ "check": <fablex check envelope>, "build": { output, layout, loads_in_game, bytes, parts, bones, morph_targets, extra_bones, ... } }`, with `build` set to `null` when nothing was written.

:::note[No game layout yet]
Until the game's layout is mapped, `build` without `--layout` stops with a message, and `--layout synthetic-v1` writes a test file the game cannot load. `fablex mesh layouts` lists what exists.
:::

## `fablex mesh export`

```bash
fablex mesh export body.modelbin -o body.glb
fablex mesh export body.modelbin -o skeleton.glb --skeleton-only
```

Writes a decodable `.modelbin` as glTF (`.glb`, or text `.gltf` with the data embedded), following the same conventions `build` reads, so `export` then `build` gives the same values back. `--skeleton-only` writes just the bones and their rest pose: the target skeleton to rig a new mesh to. Files exported from the game stay on your machine; never ship or share them.

## `fablex mesh sample`

```bash
fablex mesh sample ./practice
```

Writes `sample_body.modelbin` (a made-up 20-bone character with a skinned torso, two LODs and one morph target, in the test layout) and `sample_body.reference.json` (its body family reference data). Use it to try `export`, the Blender add-on and `build` before the game is out.
