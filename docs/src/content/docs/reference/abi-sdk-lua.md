---
title: ABI, C/C++/Rust SDK & LuaLS API
description: Reference for sdk-types/fablex_sdk.h, crates/fablex-sdk (config, keybinds, co-saves), and sdk-types/fablex_api.lua.
---

The C header, the C++ and Rust SDKs and the Lua stubs described here are the files your editor and compiler use. The C header and the Lua stubs are generated from FableExt's Rust source, and tests check that they still match it.

## Execution and commit-point rules

These two rules have applied to both Lua scripts and native plugins since `0.1.0`:

- **Writes take effect at the next commit point.** Today that means right away, but later it may be the end of the frame. A function that changes game state reports whether the change was accepted. Don't rely on reading your own write back inside the same callback.
- **A mod's callbacks run one at a time, on a thread that FableExt chooses.** Don't keep a game pointer from one callback to the next.

## C ABI header (`fablex_sdk.h`)

- **Artifact:** `sdk-types/fablex_sdk.h` (generated from `crates/fablex-abi` via `cbindgen = "0.29"` with LF line endings and verified against C11 `-std=c11` and C++17 `-std=c++17` in CI).
- **ABI Constants:** `FABLEX_ABI_MAJOR = 0`, `FABLEX_ABI_MINOR = 3`, and the oldest ABI the host still loads, `FABLEX_ABI_MIN_MAJOR`.`FABLEX_ABI_MIN_MINOR` (today also `0.3`, so before 1.0 a plugin must match the host minor; a plugin outside the range fails with `FX-E108`, which says whether to update the mod or FableExt; see the [stability policy](/reference/stability/)), `FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1 = 1`, domain IDs `1..=6`, and required DLL export `fablex_plugin_entry`.
- **Core structs:**
  - `FablexStr { ptr: *const u8, len: usize }` and `FablexBytes { ptr: *const u8, len: usize }`
  - `FablexVec3 { x: f32, y: f32, z: f32 }`
  - `FablexStatus` (`FablexStatus_Ok = 0`, negative error codes)
  - `FablexHostApi`: `struct_size`, `abi_major`, `abi_minor`, `host_ctx`, `log`, `emit_event`, `subscribe_event`, `cosave_get`, `cosave_set`, `cosave_delete`, `get_config_toml`, `query_domain(host_ctx, domain_id, min_version)`, `resolve_id`, `get_build_info`, `hook_install`, `hook_remove` (see [Address Library](/reference/address-library/)), and (new in 0.2, appended at the end) `provide_interface`, `query_interface`, `call_interface`, `has_capability`, `cosave_actor_get`, `cosave_actor_set`, `cosave_actor_delete`, then (appended, no version bump: check `struct_size`) `resolve_field(host_ctx, mod_id, id, out_offset, out_value_type)` with `FABLEX_VALUE_*` type codes, then `lease_acquire`, `lease_release`, `lease_check` ([actor control leases](/reference/leases/)), then `morph_set`, `morph_get`, `morph_value`, `morph_clear` ([smooth body morphing](/cookbook/smooth-body-morphing/)), then (new in 0.3, appended at the end) `pipeline_register`, `pipeline_remove`, `pipeline_constant` ([value pipelines](/reference/lua/pipeline/)), and (appended, no version bump: check `struct_size`) `actuate(host_ctx, mod_id, name, args_json, out_buf, buf_cap, out_len)` ([Shared contracts & actuators](/reference/contracts/)), `run_on_frame_thread(host_ctx, mod_id, callback, user_data)`, `unsubscribe_event(host_ctx, mod_id, handle)`, `content_get`, `content_list`, `contract_ask`, `contract_list`, `input_state(host_ctx, mod_id, out_state)`, `input_events(host_ctx, mod_id, out_events, cap, out_count)`, and `input_capture(host_ctx, mod_id, devices)` ([Input for native plugins](/reference/plugin-input/))
  - `FablexPluginVTable`: `struct_size`, `abi_major`, `abi_minor`, `plugin_ctx`, `mod_id`, `on_register`, `on_world_pre_init`, `on_world_ready`, `on_tick`, `on_unload`

## C++ wrapper (`fablex.hpp`)

- **Artifact:** `sdk-types/fablex.hpp`: header-only C++17 over `fablex_sdk.h` (which it includes), MIT like the rest of `sdk-types/`. `fablex new <id> --lang cpp` copies both headers into `include/`.
- **`FABLEX_PLUGIN(Class, "mod-id")`** writes `fablex_plugin_entry`, checks `abi_major` and the host table size, and routes the lifecycle callbacks to your `fablex::Plugin` subclass. Exceptions never cross into FableExt: their text goes to the log, and a lifecycle callback returns `FablexStatus_ErrInternal`. FableExt makes one object of your class and destroys it right after `on_unload`, so the guards below can be members.
- **`fablex::Host`** wraps the full `FablexHostApi` table: logging (`info`, `warn`, ...), events (`emit`, `subscribe`, `subscribe_scoped` → `EventSubscriptionGuard`, `unsubscribe`), frame-thread marshaling (`run_on_frame_thread`), config (`config_toml`, `config_int`, `config_float`, `config_bool`), global and per-actor co-save (`cosave_*`, `cosave_actor_*`), `has_capability`, `build_info_json`, `query_domain`, `resolve_id`, `resolve_field` / `resolve_field_offset` (`FieldOffset::read`/`write`), detours (`hook_install`, `hook_install_scoped` → `HookGuard`, `hook_remove`), interop (`provide_interface`, `query_interface`, `call_interface`), actor leases (`lease_acquire` → `LeaseGuard`, `lease_release`, `lease_check`), morphs (`morph_set`, `morph_get`, `morph_value`, `morph_clear`), value pipelines (`pipeline_register`, `pipeline_register_scoped` → `PipelineGuard`, `pipeline_constant`, `pipeline_constant_scoped`, `pipeline_remove`), `actuate`, content records (`content_get`, `content_list`), shared contracts (`contract_ask`, `contract_list`), and keyboard and mouse (`input`, `capture_input`, `release_input`). Each call checks `struct_size` so older hosts fail cleanly instead of reading past the table.

## Safe Rust SDK (`fablex-sdk`)

- **`FablexPlugin` & `export_fablex_plugin!`:** a safe trait around `FablexPluginVTable`. Panics are caught with `std::panic::catch_unwind` before they reach FableExt, and their text goes to the log.
- **`HostApi::keep()` → `KeptHost`:** only `on_register` receives the host. Keep a `KeptHost` there, and you can log, send events, use the co-save and config, or pass work from a detour or worker thread to `run_on_frame_thread` in `on_world_ready`, `on_tick` and the other callbacks. The host keeps its API table valid until `on_unload` returns (the same rule holds for C and C++ plugins that store the `FablexHostApi` pointer).
- **Dependency:** `fablex new <id> --lang rust` writes `fablex-sdk = { git = "https://github.com/fallenclocks/fable-ext", tag = "<release tag>" }` into `Cargo.toml` when `fablex` is a release build, pinned to that release, or `branch = "main"` from a development build (with a comment to pin a tag before you release), or a `path` entry with `--sdk-path`. The SDK is not on crates.io, so a crate there with a `fablex` name is not ours. It also writes `.cargo/config.toml` with `+crt-static`, so the plugin DLL does not need the Visual C++ Redistributable (`fablex check` warns with `FX-W406` when a plugin imports it). Domain clients (`try_query_*`, `DomainQueries`) need the `experimental-domains` feature and are parked: the host returns `NULL` for every domain (see [RPG domains](/reference/rpg-domains/)).
- **Other `HostApi` methods:**
  - `provide_interface`, `call_interface`, `query_interface` ([Expose a framework API](/cookbook/expose-a-framework-api/))
  - `has_capability` (see the capability table below)
  - `resolve_id`, `resolve_field` (returns a `FieldOffset`), `build_info_json`, and the unsafe `hook_install` / `hook_remove` ([Address Library](/reference/address-library/))
  - `lease_acquire` with a `LeaseSpec` (returns an RAII `LeaseGuard`), and `lease_release` ([actor control leases](/reference/leases/))
  - `morph_set` with `MorphOptions` ([smooth body morphing](/cookbook/smooth-body-morphing/))
  - `pipeline_register` / `pipeline_register_scoped`, `pipeline_constant_*` / `pipeline_constant_*_scoped` (returns an RAII `NativePipelineGuard`), `pipeline_remove` (value pipelines, ABI 0.3)
  - `subscribe_event` / `subscribe_event_scoped` (returns an RAII `EventSubscriptionGuard`), `unsubscribe_event`, and thread-safe `run_on_frame_thread`
  - `actuate(name, args_json)`, `world_flag(flag)`, `content_get_json`, `content_list_ids`, `contract_ask_json`, `contract_list_json` ([Shared contracts & actuators](/reference/contracts/))
  - `input()` (returns an `InputFrame`), `capture_input(devices)` and `release_input()` ([Input for native plugins](/reference/plugin-input/)), with key codes in `fablex_sdk::vk`
  - `cosave()` and per-actor `cosave().actor(id)`
- **Layered TOML config:** reads `<mod_id>/config.defaults.toml`, which never changes, merged with the player's `FableExtMods/_config/<mod_id>.toml` (written to a temp file and renamed, so it is safe in MO2's Overwrite).
- **Keybinds:** `KeybindDescriptor` matching `manifest.schema.json` keybind definitions.
- **Co-save persistence (`CoSaveStore`):** the `.fablex` file format (`FXCS` magic, format v3 with a 160-byte header, SHA-256 save-bytes pairing, per-actor entries, and per-mod schema ledger; v1 and v2 still load and upgrade to v3; CRC32 integrity, atomic temp+rename). It stores binary entries named `<mod_id>:<slug>` and never touches the game's save files.

## LuaLS stubs (`fablex_api.lua`)

- **Artifact:** `sdk-types/fablex_api.lua` (generated by `fablex-script` and referenced via `.luarc.json`).
- Every function is documented with its arguments, errors and an example in the [Lua API reference](/reference/lua/), generated from these stubs.
- It has LuaCATS type annotations for:
  - `fablex.log.{trace,debug,info,warn,error}`
  - `fablex.config.{get,get_all,set,reload,on_change}` (dotted keys; see [Mod settings menu](/reference/settings-menu/#for-mod-authors))
  - `fablex.cosave.{get,set,delete,list_keys,pairing}` and `fablex.cosave.actor(id)`
  - `fablex.pipeline(seam)` (phase-ordered value pipelines: `validate`, `override`, `add`, `multiply`, `clamp`, `post_commit`)
  - `fablex.hooks.{on,off}` and `fablex.mod.{active_mods,is_mod_loaded,plugin_state,has_domain}`
  - `fablex.interop.{provide,call,get,version}`, `fablex.contracts.{provide,ask,list}`, `fablex.act.*` ([Shared contracts & actuators](/reference/contracts/)), and `fablex.has(capability)`
  - `fablex.events.{on,off,emit}`, with an optional actor filter for `actor.*` topics
  - `fablex.actors.{get,player,loaded}`, `fablex.tags.{of,has,item,defined}` and `fablex.bodies.{list,get,assign,clear}` (see [Character data](/reference/character-data/#lua-api))
  - `fablex.addr` (game functions and fields by ID; see [Address Library](/reference/address-library/#lua-fablexaddr)), `fablex.leases` ([Actor control leases](/reference/leases/)), `fablex.morphs` ([Smooth body morphing](/cookbook/smooth-body-morphing/)), `fablex.content` ([New items and files](/reference/new-content/)) and `fablex.input` (keybinds from the manifest)
  - `fablex.domains.{character,ui,economy,npc_social,combat,world}`: tables, `nil` when the game build does not offer the domain (parked `0.x-experimental`)
  - `fablex.player`, `fablex.inventory`, `fablex.stats` (gameplay API; see [Write a cheat mod](/cookbook/write-a-cheat-mod/). Item and stat IDs are placeholders until the game build is mapped.)
  - `fablex.residents`, `fablex.settlements` (read-only, for what the game build has mapped; see [Residents and settlements](/reference/address-library/#residents-and-settlements).)
  - `fablex.world` (in-game clock: `game_time_hours`, `game_day`, `time_of_day`, `on_time_skipped`) and `fablex.ui` (overlay windows for Lua mods; see [Overlay windows](/reference/overlay-windows/#lua-mod-windows)).
  - Frame scheduling: `fablex.after`, `fablex.every`, `fablex.task`, `fablex.wait`, `fablex.yield`, `fablex.cancel`, `fablex.now` (see [Keep frames smooth](/cookbook/tier2-lua-scripting/#keep-frames-smooth))
  - Lifecycle globals a script may define: `on_init`, `on_world_pre_init`, `on_world_ready`, `on_tick(dt)`, `on_reload`, `on_save`, `on_load`, `on_shutdown`. After a hot reload the new scripts get `on_init`, `on_world_pre_init` and `on_world_ready` again (only those already reached), then `on_reload`.
- The game-independent Lua API (`fablex` lifecycle/timers/tasks, `log`, `config`, `events`, `cosave`, `interop`, `mod`, `hooks`, `pipeline`, `contracts`) is stable from launch; game-facing namespaces (`player`, `inventory`, `stats`, `world`, `residents`, `settlements`, `leases`, `addr`, `act`, `ui`, `input`) are **Preview until verified in game**, and `actors`, `tags`, `bodies`, `morphs`, `content` and three `act` functions are **Experimental**, because they do nothing in Fable yet (see [Experimental features](/reference/experimental/)). The stubs and the reference mark both. Deprecated functions are tagged `---@deprecated` in the stubs and warn with `FX-E404` (see the [stability policy](/reference/stability/)).
- Every function on the `fablex` table has a stub. `cargo test -p fablex-script --test luals_coverage` goes through the live table in a VM and fails if a binding has no stub, or a stub has no binding.

### Using the stubs in VS Code (LuaLS)

1. Install the **Lua** extension (sumneko / LuaLS) in VS Code.
2. Scaffold the mod with `fablex new <id> --lang lua`. It copies the stubs to `.fablex/types/fablex_api.lua` and writes a `.luarc.json` that points the language server at them:

```json
{
  "runtime.version": "Lua 5.4",
  "workspace.library": [".fablex/types"],
  "workspace.checkThirdParty": false,
  "diagnostics.globals": ["fablex", "on_init", "on_world_pre_init", "on_world_ready", "on_tick",
                          "on_reload", "on_save", "on_load", "on_shutdown"]
}
```

3. Open the mod folder, open `scripts/init.lua` and type `fablex.` to get completion, signatures, descriptions and type checking. After updating FableExt, run `fablex sync-sdk .` in the mod folder to refresh the API types and schemas in `.fablex/`.
4. Optional: [`fablex names`](/reference/cli/#fablex-names) adds the game's own item, quest and other names to the suggestions. It reads them from your copy of the game.

## Events FableExt sends

Lua mods subscribe with `fablex.events.on`, native plugins with `subscribe_event` (`subscribe` in `fablex.hpp`). Mods can't send these topics themselves, so a handler can trust that they come from FableExt.

| Topic | Payload | When |
| :--- | :--- | :--- |
| `fablex.game.saving` | `save_path` | The game is saving, just before the mods' save data is written. |
| `fablex.game.loaded` | `save_path`, `had_cosave`, `pairing` | A save and the mods' data for it are loaded. |
| `fablex.game.closing` | none | The player closes the game. |
| `fablex.quest.transition` | see [Quest graphs](/reference/quest-graphs/) | A quest graph changed state. |
| `config.changed` | `mod_id`, `key`, `value`, `old_value`, `source` | A mod setting changed. |
| `world.time_skipped` | `hours`, `from_hours`, `to_hours`, `reason` | The clock jumped (sleeping, waiting, fast travel). In the game, it comes about half a second after the jump, and `reason` is `other`. |
| `actor.*` | see [Character data](/reference/character-data/) | Something happened to an actor. |

All other `fablex.*` topics are reserved too, except `fablex.quest.event`, which mods send to move a quest graph on.

**`fablex.game.closing`** is the place to write a file of your own or to close a connection:

- The game waits for your handler, so keep it short.
- The save is already written. Data that you put in the co-save now is lost.
- No frame follows, so timers and frame tasks that you start now never run.
- It is not sent when the game crashes or is ended in Task Manager, or while your mod is suspended or off for the loaded save.
- Scripts can define `on_shutdown` instead, which runs right after the event.

## Framework interop

Mods publish versioned interfaces named `<mod id>/<name>` and call each other's with JSON arguments and results. Declare them in the manifest (`provides`, `requires_interfaces`). If a provider is missing or too old, you get `FX-E110`. See [Expose a framework API](/cookbook/expose-a-framework-api/) for Lua, Rust and C examples.

| Lua | Rust (`HostApi`) | C (`FablexHostApi`) |
| :--- | :--- | :--- |
| `fablex.interop.provide(name, version, handlers)` | `provide_interface(name, version, handler)` | `provide_interface` |
| `fablex.interop.get(full_name, req)` / `call(full_name, method, args)` | `call_interface(full_name, req, method, args)` | `call_interface` |
| (none) | `query_interface(full_name, req)` | `query_interface` (raw vtable pointer, native only) |

## Capability flags

Capabilities say what FableExt can do in the running game. Require one with `required_capabilities` in the manifest (`FX-E111` if absent), or test it with `fablex.has(name)` / `host.has_capability(name)`.

| Capability | Meaning |
| :--- | :--- |
| `core.interop` | Framework-to-framework interfaces. Always on. |
| `core.leases` | Exclusive [actor control leases](/reference/leases/) with refusals that name the holder. Always on. |
| `cosave.actor` | Per-actor co-save data. Always on. |
| `actors.identity` | The bridge gives actors persistent IDs that survive save and load. |
| `actors.enumerate` | The bridge can list live actors (used to clean up per-actor data). |
| `actors.events` | Actor spawn and despawn events are delivered. |
| `bodies.assign` | The bridge can assign body meshes to actors. |
| `morphs.apply` | [Morph channel](/cookbook/smooth-body-morphing/) values change actors' bodies in game. |
| `content.items` | New items from `content/*.json` are created in game ([New items and files](/reference/new-content/)). |
| `leases.ai_pause` | `ai_pause` leases pause the actor's AI in game. |
| `leases.equipment_hide` | `equipment_hide` leases hide an equipment slot from drawing in game (inventory unchanged). |
| `patch.set_if_default` | Data patches support the weak override operation `set_if_default`. Always on. |
| `pipeline.v1` | Phase-ordered value pipelines (`fablex.pipeline`) are active. Always on. |
| `pipeline.economy.price` | The `economy.price` value seam is wired on this game build. |
| `pipeline.economy.property_income` | The `economy.property_income` value seam is wired on this game build. |
| `pipeline.economy.job_reward` | The `economy.job_reward` value seam is wired on this game build. |
| `pipeline.combat.damage` | The `combat.damage` value seam is wired on this game build. |
| `cosave.pairing` | Co-save files are bound by SHA-256 hash to their save file bytes. Always on. |
| `cosave.isolation` | Mod-range content is stripped before the game writes its save and restored afterwards. |
| `actuator.adjust_gold` | The `AdjustGold` actuator is wired on this build. |
| `actuator.spawn_item` | The `SpawnItem` actuator is wired on this build. |
| `actuator.modify_stat` | The `ModifyStat` actuator is wired on this build. |
| `actuator.set_npc_attitude` | The `SetNpcAttitude` actuator is wired on this build. |
| `actuator.show_toast` | The `ShowToast` actuator delivers core runtime toast notices. Always on. |
| `actuator.play_stock_emote` | The `PlayStockEmote` actuator is wired on this build. |
| `actuator.set_world_flag` | The `SetWorldFlag` actuator stores mod-owned `<mod_id>:<flag>` flags in the co-save. Always on. |
| `actuator.register_interact_prompt` | The `RegisterInteractPrompt` actuator is wired on this build. |

Today `core.interop`, `core.leases`, `cosave.actor`, `cosave.pairing`, `patch.set_if_default`, `pipeline.v1`, `actuator.show_toast` and `actuator.set_world_flag` are always on. The others depend on the game and turn on as we map it. The mock game (`fablex run`) also turns on `pipeline.economy.price`, `pipeline.combat.damage`, `content.items`, `cosave.isolation`, the two `leases.*` effects, and, with one player actor, `actors.*`, `bodies.assign`, and `morphs.apply`. `fablex check --capabilities actors.identity,actors.enumerate` checks mods as if those were present.

## Per-actor co-saves

Each mod can keep small values per actor, keyed by the actor's persistent ID (an unsigned 64-bit number; in Lua pass it as an integer, a decimal string, or a table with `persistent_id`). `id` and `persistent_id` in actor facts, events and lease info are decimal strings. An integer passed to `fablex.actors`, `tags`, `bodies`, `morphs` or `leases` is a session handle instead. Values are JSON in Lua and bytes in C and Rust; if both the scripts and the plugin of a mod use a value, the plugin must write JSON text. Limits default to 64 KiB per actor and 8 MiB per mod (`[cosave]` in [runtime config](/reference/runtime-config/#co-saves)).

```lua
local data = fablex.cosave.actor(npc.persistent_id)
data:set("mood", "grateful")
print(data:get("mood"), data.id)
```

```rust
let actor = host.cosave()?.actor(actor_id)?;
actor.set("mood", b"grateful")?;
```

## Keeping generated files in sync

Both files are generated from Rust, and tests fail if they are out of date:

```bash
cargo test -p fablex-script luals   # fablex_api.lua matches the generator
cargo test -p fablex-abi            # fablex_sdk.h matches cbindgen output
fablex codegen --check              # every file in sdk-types/, the ID catalogues included
```

If either fails, regenerate the file and commit it.
