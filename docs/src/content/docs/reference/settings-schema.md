---
title: Settings description schema
description: The optional per-mod config.ui.toml that describes pages, sections and typed settings, validated by config_ui.schema.json (FX-E113 and FX-E114).
---

A mod can ship an optional `config.ui.toml` next to `config.defaults.toml`. It describes, as data, how the mod's settings should be presented: pages, sections, and typed controls that map onto keys of `config.defaults.toml`. The contract is [`config_ui.schema.json`](/schemas/config_ui.schema.json) (Draft 2020-12), implemented by `crates/fablex-sdk/src/config_ui.rs` and checked by `fablex check`.

:::note[What exists today]
- `fablex check` validates the file. Schema or consistency problems emit [`FX-E113`](/reference/error-codes/); disagreement with `config.defaults.toml` emits [`FX-E114`](/reference/error-codes/).
- The **in-game menu that renders it is not built yet**. It may ship later as a follow-up mod.
- `fablex.config.set` in Lua does **not** validate against this file yet. The SDK has a shared value validator and clamper intended for both the menu and `config.set`, but it is not wired into Lua.
:::

## Shape

```toml
schema_version = 1            # required, must be 1
title = "My Mod"              # optional; defaults to the manifest name

[[pages]]                     # 1 to 32 pages (tabs)
id = "general"                # lowercase id, unique within its parent
label = "General"
description = "Optional text."

[[pages.sections]]            # 1 to 64 sections per page
id = "basics"
label = "Basics"

[[pages.sections.settings]]   # 1 to 128 settings per section
type = "bool"
key = "general.enabled"       # dotted path into config.defaults.toml
label = "Enabled"
```

`id` values match `^[a-z0-9][a-z0-9_-]{0,63}$`. Labels are 1 to 128 characters, tooltips and descriptions 1 to 512. Unknown fields are rejected.

## Setting types

Every setting has `type`, `key`, `label`, and optionally `tooltip` and `requires_restart` (default `false`).

| `type` | Extra fields | Stored value |
| :--- | :--- | :--- |
| `bool` | none | boolean |
| `int` | `min`, `max` (required), `step` (default 1) | integer within range |
| `float` | `min`, `max` (required), `step` (positive; omit for continuous) | number within range |
| `enum` | `options`: 1 to 64 entries of `{ value, label }` | one of the option `value` strings |
| `string` | `max_length` (1 to 4096, default 256, in characters) | string |
| `keybind` | none | table such as `{ key = "F8", modifiers = ["ctrl"] }`, matching manifest keybind fields |

Enum example:

```toml
[[pages.sections.settings]]
type = "enum"
key = "cheats.difficulty"
label = "Difficulty"
options = [
  { value = "easy", label = "Easy" },
  { value = "hard", label = "Hard" },
]
```

## Consistency rules

- `FX-E113`: invalid TOML, a violation of the JSON Schema, or an internal inconsistency such as duplicate ids or keys, or bounds where `min` is above `max`.
- `FX-E114`: a setting whose key is missing from `config.defaults.toml`, whose default has the wrong type, falls outside the declared bounds, or is not one of the declared enum options. One diagnostic is emitted per offending setting. `config.defaults.toml` must itself be readable.

Working examples: `examples/hero-morph-unlocker/config.ui.toml` and `examples/bxml-economy-rebalance/config.ui.toml`. A full walkthrough is in [Write a cheat mod](/cookbook/write-a-cheat-mod/).
