---
title: FX-E* Error Code Catalog
description: Complete structured diagnostic catalog for fablex-scene, fablex-script, fablex-cli, forzatech-bridge, fablex-stage, and MO2 Diagnose.
---

Every diagnostic emitted by FableExt (`fablex check --json`, runtime JSONL logs, and `mo2-plugin/fablex_diagnose.py`) adheres to a strict six-field structured schema:

- `code`: Identifier matching `^FX-E[1-4][0-9]{2}$`
- `severity`: `"error"`, `"warning"`, or `"info"`
- `what`: Concise summary of the failure or conflict
- `mods`: Array of involved `mod_id` strings
- `why`: Root technical cause
- `how_to_fix`: Actionable remediation steps (plus optional `location`)

## `FX-E1xx` — Manifest, Schema & Load Order

| Code | Severity | Meaning | How to Fix |
| :--- | :--- | :--- | :--- |
| `FX-E101` | `error` | Invalid `manifest.json` against [`manifest.schema.json`](/schemas/manifest.schema.json) or invalid `mod_id` / directory mismatch. | Ensure `schema_version` is `1`, `mod_id` matches `^[a-z0-9][a-z0-9_-]{1,63}$` and the folder name, and required fields exist. |
| `FX-E102` | `error` | Missing or SemVer-incompatible dependency declared in `dependencies` (or incompatible `optional_dependencies`). | Install the missing dependency or update the SemVer constraint in `manifest.json`. |
| `FX-E103` | `error` | Active Fable Steam build does not satisfy `game_build_range`. | Update the mod for the active game build or adjust `game_build_range` if verified compatible. |
| `FX-E104` | `error` | Dependency or `load_after` cycle detected in the mod graph. | Break the cycle between the listed `mods` by removing or relaxing a circular `dependencies` / `load_after` edge. |
| `FX-E108` | `error` | Unsupported `abi_version` (major mismatch or host minor version older than mod requirement). | Recompile or update the mod for `abi_version: "1.0"` (`FABLEX_ABI_MAJOR = 1`), or update FableExt. |
| `FX-E109` | `error` | One or more `required_domains` (`character`, `ui`, `economy`, `npc_social`, `combat`, `world`) are unavailable or degraded. | Wait for an updated `forzatech-bridge` adapter or make the domain optional at runtime via `query_domain`. |
| `FX-E112` | `error` | Invalid `fablex_load_order.json` against [`load_order.schema.json`](/schemas/load_order.schema.json). | Regenerate `fablex_load_order.json` via MO2 (`fablex_mo2_sync.py`) or `fablex check`, or remove it to use standalone fallback. |

## `FX-E2xx` — VFS & Patch Conflicts

| Code | Severity | Meaning | How to Fix |
| :--- | :--- | :--- | :--- |
| `FX-E201` | `error` | Invalid `.patch.json` against [`patch.schema.json`](/schemas/patch.schema.json) or forbidden positional `[N]` selector. | Replace positional `[N]` indexing with attribute-keyed predicates such as `Items/Weapon[@id='sword_iron']`. |
| `FX-E202` | `error` | Typed binary coercion failure when applying a patch operation (`i32`, `f32`, `bool`, `vec3`, `string`, `hash`). | Match the target ForzaTech attribute's underlying type or fix `value_type` and `value`. |
| `FX-E203` | `error` | Invalid or corrupt ForzaTech asset header detected in `assets/` (`.modelbin`, `.swatchbin`, `.bxml`, `.str`, `.zip`/`.minizip`, `.slt`). | Re-export the asset or verify it with `fablex inspect`. |
| `FX-E205` | `info` | Last-Writer-Wins (LWW) `set` + `set` scalar override across two mods. | Informational only; reorder mods in MO2 to change priority, or switch to composable `add`/`multiply` ops. |
| `FX-E209` | `error` | Collision on an `exclusive_paths` claim or `exclusive: true` patch target. | Remove one of the conflicting mods or relax the `exclusive` claim if a composable merge is acceptable. |
| `FX-E210` | `warning` | Later mod's whole-file `assets/` override discards earlier `.patch.json` modifications on the same target. | Move the whole-file override *above* the patch mod in load order, or convert the override into a `.patch.json`. |
| `FX-E214` | `error` / `warning` | Selector matched zero nodes (`expect_matches` defaulted to `1` and `on_missing` was not `"skip"`). | Fix the keyed selector path, or set `"on_missing": "skip"` / `"expect_matches": 0` for optional compatibility patches. |
| `FX-E215` | `error` | Selector matched multiple nodes without `"allow_multi_match": true`. | Narrow the predicate (e.g. `[@id='...' and @tier='2']`) or explicitly set `"allow_multi_match": true`. |
| `FX-E216` | `warning` | Patch targets a subtree removed by an earlier mod's `remove` operation; skipped cleanly. | Reorder mods, add a `"when": { "mod_not_loaded": "..." }` guard, or patch before removal. |

## `FX-E3xx` — Engine Bridge & DX12 Overlay

| Code | Severity | Meaning | How to Fix |
| :--- | :--- | :--- | :--- |
| `FX-E302` | `warning` / `error` | Byte-pattern signature failed to resolve on the current Steam build; affected RPG domain is degraded. | Run with `fablex.recon = true` and update signature definitions in `forzatech-bridge` for the new Steam build. |
| `FX-E310` | `warning` / `info` | DX12 ImGui overlay turned off on purpose (safe mode, or explicit `ui.overlay_enabled = false`). The overlay is also off by default without logging this code. | Expected in safe mode; set `ui.overlay_enabled = true` in `_config/fablex.toml` to turn the overlay on. |
| `FX-E312` | `error` | DX12 device removed or reset (`DXGI_ERROR_DEVICE_REMOVED` / `DXGI_ERROR_DEVICE_RESET`). | Check GPU driver stability, disable conflicting third-party overlays, or enable safe mode (`FX-E310`). |

## `FX-E4xx` — Runtime Sandbox, SEH & Rollback

> **Not yet enforced.** The `FX-E501` to `FX-E504` checks are implemented in `fablex-stage` (`safety_gate`) but boot does not call them yet; wiring them into Stage 0 and Stage 1 is tracked in issue #17. Until then, setting `FABLEX_DISABLE=1` does **not** stop hooks or mods: to disable fable-ext, remove the proxy DLL (`version.dll` or `winhttp.dll`) from the game folder.

| Code | Severity | Meaning | How to Fix |
| :--- | :--- | :--- | :--- |
| `FX-E401` | `error` | Tier 2 Lua 5.4 syntax or runtime error; offending callback quarantined with file/line traceback while host and healthy mods stay alive. | Fix the Lua error shown in the traceback inside `scripts/*.lua`; hot-reload clears quarantine once fixed. |
| `FX-E402` | `error` | Tier 2 Lua mod exceeded `max_memory_bytes` or `max_instructions_per_call` budget and was quarantined. | Optimize allocations/loops in the callback or raise `lua_limits` in `manifest.json` if justified. |
| `FX-E405` | `error` | Tier 3 native plugin triggered an SEH hardware fault (e.g. `STATUS_ACCESS_VIOLATION`), attributed at the FFI boundary before fail-fast + crash zip capture. | Inspect `attribution.json` and `crash.dmp` inside `FableExtMods/_runtime/crash_reports/crash_report_*.zip` and disable or fix the attributed DLL. |
| `FX-E406` | `error` / `warning` | Tier 3 native plugin returned a logical `FablexStatus::Err*` error code. | Check structured logs for the `FablexStatus` code and plugin `mod_id`. |
| `FX-E407` | `warning` / `error` | Transactional boot rollback executed after preflight or `on_world_pre_init` failure. | Fix the root preflight/initialization error so VFS mounts, callbacks, and VMs can commit cleanly. |
| `FX-E501` (not yet enforced) | `error` | Kill switch engaged (`FABLEX_DISABLE=1`, `FableExtMods/_config/DISABLE_FABLEX`, or `[safety] kill_switch = true`). fable-ext stays disabled for this launch. | Remove the kill switch. |
| `FX-E502` (not yet enforced) | `error` | Microsoft Store / Game Pass (GDK) build detected (package identity, `WindowsApps`/`XboxGames` install path, or `MicrosoftGame.Config` next to the EXE). Refuses to arm; passive recon only if `[fablex] recon = true`. | Use the Steam build. |
| `FX-E503` (not yet enforced) | `error` | Anti-cheat module loaded in the game process (EasyAntiCheat, BattlEye, ...). fable-ext disables itself completely, recon included. | Launch the game offline without anti-cheat; fable-ext is single-player only. |
| `FX-W503` (not yet enforced) | `warning` | Anti-cheat files ship next to the game EXE but no anti-cheat module is loaded. fable-ext arms and re-checks on the first frame. | Nothing to do. |
| `FX-E504` (not yet enforced) | `error` | Online session detected. fable-ext refuses to arm (or disarms) until the game restarts offline. | Play offline; fable-ext is single-player only. |
