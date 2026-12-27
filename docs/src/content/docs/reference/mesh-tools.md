---
title: Mesh tools (fablex mesh)
description: Inspect .modelbin files, survey a game folder safely, compare surveys across patches, lint meshes, and compile glTF into .modelbin.
---

`fablex mesh` has the command-line tools for meshes. They show what is in a `.modelbin` without Blender, count which formats a game install uses without copying anything out of it, find mesh mistakes that you would otherwise only see in the game, and convert glTF to `.modelbin` and back. The [Blender add-on](/reference/blender-addon/) runs these same commands.

:::note[Decoders come later]
Today the tools read the `'Grub'` bundle that wraps every `.modelbin`: its version, the blob table, blob versions and the metadata on each blob. Reading meshes, skeletons and morph targets takes a decoder for each format version, and we can only add those once we have seen real files. If a file's version has no decoder, `mesh info` says `not_decoded` and the mesh lint rules have nothing to check. The only decoder and writer so far are for `synthetic-v1`, a test layout that the game can't load. It lets us test the whole process now.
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

**What the report never holds:** file contents, names stored inside files, vertex data, or file paths. Paths appear only if you pass `--paths`, which makes the report specific to your install. [`mesh_survey.schema.json`](/schemas/mesh_survey.schema.json) limits every key in the report to tags, version numbers, bucket names and error codes, and each list to 257 entries, so even a crafted file can't push data into it. Encrypted archive members are counted, never decrypted.

If you survey the same folder twice, you get the same report, byte for byte.

### Share a survey from your own install

If you own the game, you can help us add a decoder or check whether a patch changed the format:

1. Run the survey on your local install. The game files stay on your machine.

   ```bash
   fablex mesh survey "<game folder>" --label "<game> <version>" --out survey.json
   ```

2. Open `survey.json` and check it. It is a JSON file that contains only counts.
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

The rules work on a general mesh model that doesn't depend on the engine. We test each one on made-up meshes today, and it will work on real files once there is a decoder for their version.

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

Writes a decodable `.modelbin` as glTF (`.glb`, or text `.gltf` with the data embedded). It follows the same conventions that `build` reads, so `export` then `build` gives the same values back. `--skeleton-only` writes just the bones and their rest pose, which is the target skeleton to rig a new mesh to. Keep files exported from the game on your own machine and never ship or share them.

## `fablex mesh sample`

```bash
fablex mesh sample ./practice
```

Writes `sample_body.modelbin` (a made-up 20-bone character with a skinned torso, two LODs and one morph target, in the test layout) and `sample_body.reference.json` (its body family reference data). Use it to try `export`, the Blender add-on and `build` before the game is out.
