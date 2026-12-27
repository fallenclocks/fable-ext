---
title: JSON schemas
description: The JSON Schemas for every file a mod ships or FableExt writes, with where each file lives and what it holds.
---

Every JSON or TOML file that a mod ships, and most reports that FableExt writes, has a **JSON Schema (Draft 2020-12)** in `schemas/`. This site serves them from `/schemas/`, and CI checks that they match the code. Sections 1 to 14 are in use. Sections 15 and 16 are drafts and may change.

## Virtual paths

Every path a mod names (patch `target`, `exclusive_paths`, `tiers` entries, load-order files) is a **virtual path**: relative, `/`-separated, at most 1024 characters, and safe to create on Windows. That rules out `\`, `:`, control characters, empty segments, `.` and `..`, the characters `< > " | ? *`, segments that end in `.` or a space (Windows drops those, so another file would be used), and Windows device names such as `CON`, `NUL`, `AUX`, `COM1` or `LPT1`, with or without an extension (`nul.txt`). Non-ASCII names are fine. `fablex check` reports a path that breaks these rules; the runtime refuses it.

When FableExt reads a mod's folder it never follows links or junctions, and a script listed in the manifest must be inside the mod's own folder.

## 1. Mod manifest (`manifest.schema.json`)

- **Schema file:** [`manifest.schema.json`](/schemas/manifest.schema.json)
- **Location in mod:** `<mod_id>/manifest.json`
- **Required fields:** `schema_version` (`1`), `mod_id` (`^[a-z0-9][a-z0-9_-]{1,63}$`), `name`, `version` (strict SemVer 2.0.0).
- **Optional fields:** `abi_version` (required only for mods shipping native plugins in `tiers.plugins`; checked against the host's supported ABI range with `FX-E108`), `requires_fablex` (SemVer range matched against the running FableExt version in a lenient pre-pass before strict validation; emits `FX-E116` "update FableExt" if too old, while unrecognized fields at runtime emit `FX-E117`), `author`, `description`, `license`, `homepage`, `nexus_mod_id` (your Nexus page's number; mod managers use it for [update alerts](/getting-started/mo2-and-nexus/#update-alerts-set-nexus_mod_id)), `game_build_range`, `dependencies`, `optional_dependencies`, `conflicts` (mod ID to SemVer range; if both are enabled, the one that loads first stays on and the other is switched off with `FX-E209`), `load_after`, `load_before`, `required_domains` (`character`, `ui`, `economy`, `npc_social`, `combat`, `world`), `requires_ids` (address-library IDs, see [Address Library](/reference/address-library/)), `exclusive_paths`, `tiers` (`assets`, `patches`, `scripts`, `plugins`), `lua_limits` (`max_memory_bytes`, `max_instructions_per_call`, `max_instructions_per_tick`, `max_run_ms`), `keybinds`, `content_rating` (`general` or `mature`, see below), `provides` and `requires_interfaces` (see [Expose an API from your framework](/cookbook/expose-a-framework-api/)), `required_capabilities` (see [capability flags](/reference/abi-sdk-lua/#capability-flags)), `pipeline_overrides` (value pipeline seams where the mod may set a base value, see [`fablex.pipeline`](/reference/lua/pipeline/)), `contracts` (`provides` and `uses`, see [Shared contracts](/reference/contracts/)), and `cosave` (`schema`: the version of the mod's co-save data, see [Co-saves](/reference/runtime-config/#co-saves), and `migrations`, below).
- **`cosave.migrations`:** steps that upgrade data saved by an older version of your mod, each `{ from, to, ops }` with an optional `description`. The operations are `rename_key`, `copy_key`, `delete_key`, `set_default`, `set_value` and `transform_number`, plus field edits; the schema lists them all. They run when an older save loads. Try them first with [`fablex save migrate --dry-run`](/reference/cli/#fablex-save).
- **`content_rating`:** `"general"` (the default when absent) or `"mature"`. Mod managers show it, so players can see which mods in a collection or profile are mature-rated, and `fablex check` reports it. FableExt does not filter, hide or block anything because of it. It does not replace the adult-content tag that a mod page needs on its host.

## 2. Declarative data patch (`patch.schema.json`)

- **Schema file:** [`patch.schema.json`](/schemas/patch.schema.json)
- **Location in mod:** `<mod_id>/patches/*.patch.json`
- **Required fields:** `schema_version` (`1`), `target` (normalized relative VPath), `operations` (non-empty array).
- **Paths use IDs:** every `path` must pick entries by an attribute (`Items/Weapon[@id='sword_iron']/@base_damage`). Positions such as `[N]` are **always rejected** (`FX-E201`).
- **Operations:** `set`, `set_if_default`, `add`, `multiply`, `clamp`, `append`, `prepend`, `insert_before`, `insert_after`, `upsert`, `merge_attrs`, `remove`, with `value_type` (`i32`, `f32`, `bool`, `vec3`, `string`, `hash`), `expect_matches`, `allow_multi_match`, `on_missing`, `exclusive`, `value_from_config`, and `when` guards that can be nested (`mod_loaded`, `mod_not_loaded`, `build_gte`, `config`, `attr_equals`, `all`, `any`, `not`).

## 3. Load order IPC (`load_order.schema.json`)

- **Schema file:** [`load_order.schema.json`](/schemas/load_order.schema.json)
- **Location at runtime:** `FableExtMods/fablex_load_order.json` (written into MO2 Overwrite by `mo2-plugin/fablex_mo2_sync.py` or generated by `fablex-cli`).
- **Required fields:** `schema_version` (`1`), `generated_by` (`"mo2" | "cli" | "standalone"`), `generated_at` (RFC 3339 timestamp), `mods` array (`mod_id`, `enabled`, `priority`, optional `staging_dir`, `real_path`, `source_mod_name`).
- **Optional fields:** `profile`, `game_root`. Violations emit `FX-E112`.

## 4. Settings description (`config_ui.schema.json`)

- **Schema file:** [`config_ui.schema.json`](/schemas/config_ui.schema.json)
- **Location in mod:** `<mod_id>/config.ui.toml` (optional; TOML validated as JSON)
- **Required fields:** `schema_version` (`1`), `pages` (each with `sections`, each with typed `settings` of type `bool`, `int`, `float`, `enum`, `string`, `color` or `keybind`).
- Violations emit `FX-E113`; disagreement with `config.defaults.toml` emits `FX-E114`. The in-game [mod settings menu](/reference/settings-menu/) renders it. Full guide: [Settings description schema](/reference/settings-schema/).

## 5. Mesh info report (`mesh_info.schema.json`)

- **Schema file:** [`mesh_info.schema.json`](/schemas/mesh_info.schema.json)
- **Produced by:** `fablex mesh info <file> --json`
- **Fields:** `schema_version` (`1`), `report` (`"mesh_info"`), `file`, optional `entry`, `bundle` (byte order, version, sizes, blob count), `blobs` (tag, version, offset, size, optional `name`, metadata tags), `tag_counts`, `unknown_tags`, and `decoded`: either `{ "status": "not_decoded", "reason": ... }` or the decoded `meshes`, `skeleton`, `materials` and `morph_targets`.

## 6. Mesh survey report (`mesh_survey.schema.json`)

- **Schema file:** [`mesh_survey.schema.json`](/schemas/mesh_survey.schema.json)
- **Produced by:** `fablex mesh survey <dir> --json`; compared with `fablex mesh survey-diff`.
- **Fields:** counts only. Every key is limited by a pattern (4CC tags, version numbers, size buckets, error codes) and every histogram to 257 keys, so the report cannot carry file contents. `paths` appears only with `--paths`. See [Mesh tools](/reference/mesh-tools/).

## 7. Character tags (`character_tags.schema.json`)

- **Schema file:** [`character_tags.schema.json`](/schemas/character_tags.schema.json)
- **Location in mod:** `<mod_id>/character/tags.json`
- **Fields:** `define` (tags in the mod's own `<mod_id>:` namespace, with a description) and `attach` (lists of tags put on `templates`, `items`, `packages` or `animations`). Errors emit `FX-E601` and `FX-E602`. Full guide: [Character data](/reference/character-data/).

## 8. Body packages (`character_bodies.schema.json`)

- **Schema file:** [`character_bodies.schema.json`](/schemas/character_bodies.schema.json)
- **Location in mod:** `<mod_id>/character/bodies.json`
- **Fields:** `families` (`id`, `bones`, `uv_layout`, informational `age_class`), `packages` (`id`, `family`, `mesh`, `materials`, `lods`, `shape_defaults`), `fits` (which items or assets fit which families) and `rules` (`id`, `priority`, `when` condition, weighted `pick`, `exclusive`). Errors emit `FX-E601` to `FX-E603`; overlaps emit `FX-W610` and `FX-E611`. Full guide: [Character data](/reference/character-data/).

## 9. Character exclusion list (`character_exclusions.schema.json`)

- **Schema file:** [`character_exclusions.schema.json`](/schemas/character_exclusions.schema.json)
- **Location at runtime:** `FableExtMods/_user/character_exclusions.json` (the player's file, never shipped by a mod).
- **Fields:** `actors` (persistent actor IDs), `templates` and `tags`. Anything listed here is left alone by every character mod (`FX-I613`).

## 10. Patch-day report (`patch_report.schema.json`)

- **Schema file:** [`patch_report.schema.json`](/schemas/patch_report.schema.json)
- **Produced by:** `fablex addrlib patch --report-json <file>`
- **Fields:** `schema` (`fablex.patch-report/1`), `new_build`, optional `baseline` (with `exe_available`), table versions, `counts` per status, `needs_attention`, and `ids`: per ID its `kind`, `status` (`unchanged`, `moved`, `added`, `repaired`, `suspect`, `needs_review`, `unresolved`), RVAs, failed `checks`, scrubbed `attempts`, and `repair` candidates with scores, evidence in words and proposed signatures. Safe to paste. See the [Patch-day runbook](/architecture/patch-day-runbook/).

## 11. Mesh sidecar (`mesh_sidecar.schema.json`)

- **Schema file:** [`mesh_sidecar.schema.json`](/schemas/mesh_sidecar.schema.json)
- **Read by:** `fablex mesh check` and `fablex mesh build` on a glTF file (`<name>.fablex.json` next to it). The Blender add-on writes it.
- **Fields:** `schema` (`1`), optional `target`, `family`, `fits`, `slot`, `materials`, `morphs`, `skeleton`, `reference`, `max_influences`. Unknown fields are refused. See [glTF conventions](/architecture/gltf-conventions/).

## 12. Extra bone declarations (`extra_bones.schema.json`)

- **Schema file:** [`extra_bones.schema.json`](/schemas/extra_bones.schema.json)
- **Written by:** `fablex mesh build --mod`, into the mod's `character/extra_bones.json`. Checked by `fablex check` (`FX-E234`).
- **Fields:** `schema` (`1`) and `bones`: each `{ id: "<mod_id>:<bone>", parent, rest: { translation, rotation, scale }, used_by }`, sorted by id.

## 13. Content records (`content.schema.json`)

- **Schema file:** [`content.schema.json`](/schemas/content.schema.json)
- **Read from:** every `*.json` in a mod's `content/` folder. Checked by `fablex check` (`FX-E240` to `FX-W244`).
- **Fields:** optional `schema_version` (`1`), `items` (each `{ id, template, name?, assets?, ext? }`) and `extend` (each `{ id, ext }` for another mod's record). Unknown fields are refused. See [New items and files](/reference/new-content/).

## 14. Morph channels (`character_morphs.schema.json`)

- **Schema file:** [`character_morphs.schema.json`](/schemas/character_morphs.schema.json)
- **Location in mod:** `<mod_id>/character/morphs.json`
- **Fields:** `channels` (`id` in the mod's own namespace, `min`, `max`, `default`, `description`). Any mod may write its own value to a declared channel; values are summed with the default and the body package's `shape_defaults`, then clamped. Errors emit `FX-E601`; writing to an undeclared channel is `FX-E602`. Full guide: [Smooth body morphing](/cookbook/smooth-body-morphing/).

## 15. Spatial deltas, draft (`spatial_delta.schema.json`)

- **Schema file:** [`spatial_delta.schema.json`](/schemas/spatial_delta.schema.json)
- **Location in mod:** `<mod_id>/world/*.json`
- **Status:** Draft (`fablex.spatial-delta/1`). Files are checked, loaded and combined, but not applied to the game world yet.
- **Fields:** `schema`, `region`, `add`, `hide`, `move`. Adds combine, hiding something twice is the same as hiding it once, and two moves of the same object are settled by priority, then load order. See [Spatial deltas (draft)](/reference/spatial-deltas/).

## 16. Quest graphs, draft (`quest_graph.schema.json`)

- **Schema file:** [`quest_graph.schema.json`](/schemas/quest_graph.schema.json)
- **Location in mod:** `<mod_id>/quests/*.json`
- **Status:** Draft (`fablex.quest-graph/1`). Graphs run when a mod sends them events. Attachments to the game's own quests do nothing yet.
- **Fields:** `schema`, `id`, `initial_state`, `attach`, `states`. Several graphs can attach to the same quest, state lives in the co-save, and effects are the same actions as `fablex.act`. See [Quest graphs (draft)](/reference/quest-graphs/).

