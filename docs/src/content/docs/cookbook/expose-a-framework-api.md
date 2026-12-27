---
title: Expose a framework API to other mods
description: Publish a versioned interface from a Lua or native framework mod, call it from other mods, and check engine capabilities.
---

If you write a framework mod (a body framework, a quest library, a settings hub), other mods will want to call it directly instead of copying its code. FableExt has a small, versioned way for mods to call each other. It works the same from Lua, C/C++ and Rust, and a Lua mod can call a native one or the other way round.

Mods only pass JSON to each other. Each one keeps its own Lua VM and its own memory, so a script error in one framework doesn't corrupt another.

## Before you build a loader

Some games ended up with several core mods that each ship their own loader, log and version, because each one solved a need the others didn't. Players then have to install all of them and find out which one broke. If FableExt is missing something you need, [open an issue](https://github.com/fallenclocks/fable-ext/issues) before you write a loader. A library that other mods use can be a normal FableExt mod.

### What a library mod should not ship

| Don't ship | Why | Use instead |
| :--- | :--- | :--- |
| Your own proxy DLL (`version.dll`, `winhttp.dll`, `dxgi.dll`) | Only one can sit next to the game, so yours and FableExt's can't both load. `fablex install` refuses such a package. | A [native plugin](/cookbook/tier3-native-plugins/) in `plugins/`. FableExt loads it and names it in crash reports. |
| Your own overlay or `Present` hook | Two overlays that hook the same call fight over input, HDR and frame generation, and crash on resize. | Lua windows with [`fablex.ui`](/reference/lua/ui/), and a [settings page](/reference/settings-schema/) from `config.ui.toml`. |
| Your own game hooks at fixed addresses | They break with each patch, and two mods can patch the same bytes. | [Address library IDs and hooks](/reference/address-library/), which several mods can share. |
| Your own save file | It isn't tied to the player's save slot, so loading an older save leaves it out of step. | The [co-save](/reference/lua/cosave/), which is saved, loaded and backed up with the slot. |
| Your own way to call between mods (shared memory, global tables, exported DLL functions) | Nothing checks versions, and a crash can't be traced to a mod. | The interfaces on this page. |

[Bounty Board](https://github.com/fallenclocks/fable-ext/tree/main/examples/bounty-board) and [Bounty Hunter](https://github.com/fallenclocks/fable-ext/tree/main/examples/bounty-hunter) are a complete library mod and a mod that uses it. Run both with `fablex run examples/bounty-board examples/bounty-hunter`.

## Names and versions

An interface is named `<provider mod id>/<name>`, for example `body_core/bodies`. The provider declares each name and its version in the manifest, and every consumer declares what it needs:

```json
{
  "mod_id": "body_core",
  "version": "1.4.0",
  "provides": { "bodies": "1.2.0" }
}
```

```json
{
  "mod_id": "outfit_swap",
  "dependencies": { "body_core": "^1.4" },
  "requires_interfaces": { "body_core/bodies": "^1.1" }
}
```

If no active mod provides `body_core/bodies` at a version matching `^1.1`, `fablex check` and the check at game start report `FX-E110` and disable the consumer, so it doesn't fail later. The provider always loads before its consumers.

Version the interface the way you would a library. A new method is a minor bump, and removing or changing a method is a major bump. Keep the interface version separate from the mod version, so that a bug-fix release of the mod doesn't look like an API change.

### Changing a major version

A mod can't provide the same name at two versions. A second `provide` of a name it already provides fails with `AlreadyProvided`. When a method has to change incompatibly, publish the new interface beside the old one under a new name, for example `body_core/bodies2` next to `body_core/bodies`, and keep both working for a while. Other mods can then move to `bodies2` when they are ready. `fablex.interop.version` tells you which names are installed.

To deprecate the old name, say so in your docs and changelog, log a warning from its handlers (once per caller is enough), and remove it in a later release. Removing it is a major change of your mod, and consumers that still require it get `FX-E110` at boot instead of a failure at call time.

## Provide an interface from Lua

Call `fablex.interop.provide` while your scripts load (at the top level of `init.lua`, not inside `on_world_ready` or a timer). Each handler takes one argument and returns one value, and both must be JSON-like: `nil`, booleans, numbers, strings and tables.

```lua
-- body_core/scripts/init.lua
local presets = { default = { height = 1.0 } }

fablex.interop.provide("bodies", "1.2.0", {
  list = function()
    local names = {}
    for name in pairs(presets) do names[#names + 1] = name end
    return names
  end,
  get = function(args)
    return presets[args.name]
  end,
  register = function(args)
    if type(args.name) ~= "string" then error("name must be a string") end
    presets[args.name] = args.preset
    return true
  end,
})
```

If a handler raises an error, the caller gets that error (logged as `FX-W111` against the provider) and the provider keeps running. If a handler runs too long, the usual Lua limits stop it, and the provider is quarantined. The caller is not.

## Call it from Lua

```lua
-- outfit_swap/scripts/init.lua
local bodies, err = fablex.interop.get("body_core/bodies", "^1.1")
if not bodies then
  fablex.log.warn("body framework not available: " .. err)
  return
end

local names = bodies.list()           -- or bodies:list()
local preset, why = bodies.get({ name = "default" })
if preset == nil and why then fablex.log.warn(why) end
```

Every call returns the result, or `nil` and an error string. `fablex.interop.call(name, method, args)` does the same without a proxy, and `fablex.interop.version(name)` tells you which version is installed, for optional features.

A provider can't call back into a mod that is calling it (A calls B, B calls A). That call fails with a re-entry error, because otherwise both would wait forever. A script may call its own mod's plugin, and the plugin may call the scripts ([example](/cookbook/combine-patches-lua-and-rust/)), but not in a circle: when Lua calls the plugin, the plugin can't call back into Lua before it returns. Chains of different mods are limited to 16 levels, shared with event dispatch.

## Provide and call from Rust

```rust
use fablex_sdk::{FablexPlugin, FablexStatus, HostApi, SdkError};
use serde_json::{json, Value};

struct BodyCore;

impl FablexPlugin for BodyCore {
    fn mod_id(&self) -> &str {
        "body_core"
    }

    fn on_register(&mut self, host: &HostApi<'_>) -> Result<(), SdkError> {
        host.provide_interface("bodies", "1.2.0", |method, args: &Value| match method {
            "list" => Ok(json!(["default"])),
            "get" => Ok(json!({ "height": 1.0, "name": args["name"] })),
            _ => Err(FablexStatus::ErrNotFound),
        })
    }
}

// In a consumer, with its own `HostApi` (from `on_register`, or `KeptHost::api()` later):
fn list_bodies(host: &HostApi<'_>) -> Result<Value, SdkError> {
    host.call_interface("body_core/bodies", "^1.1", "list", &Value::Null)
}
```

Native mods may only provide interfaces during `on_register`. Interfaces are removed when the mod unloads.

If JSON is too slow between two native frameworks, `provide_interface_with_vtable` also publishes a pointer to your own C vtable, and consumers fetch it with `query_interface(name, requirement)`. You are then responsible for that struct's layout and compatibility. Lua callers can still use the JSON path.

## Provide and call from C or C++

```c
#include "fablex_sdk.h"
#include <string.h>

#define FX_STR(lit) ((struct FablexStr){ (const uint8_t*)(lit), sizeof(lit) - 1 })

static FablexStatus bodies_invoke(void* ctx, struct FablexStr method,
                                  struct FablexStr args_json, uint8_t* out,
                                  size_t cap, size_t* out_len) {
    (void)ctx; (void)method; (void)args_json;
    static const char result[] = "[\"default\"]";
    *out_len = sizeof(result) - 1;          /* always report the full size */
    if (cap < *out_len) return FablexStatus_ErrBufferTooSmall;
    memcpy(out, result, *out_len);
    return FablexStatus_Ok;
}

/* Call this from on_register, after checking host->struct_size. */
static void provide_bodies(const struct FablexHostApi* host) {
    if (host->provide_interface) {
        host->provide_interface(host->host_ctx, FX_STR("body_core"), FX_STR("bodies"),
                                FX_STR("1.2.0"), bodies_invoke, NULL, NULL);
    }
}
```

Callers use `host->call_interface(...)` with the same two-call buffer convention as `cosave_get`: pass a buffer, and if the status is `FablexStatus_ErrBufferTooSmall`, `out_len` holds the size to retry with. The host caches the result between the two calls, so the provider runs once.

## Capability flags

Some features depend on what FableExt can do in the running game, and that grows as the game gets mapped. Mods ask for a feature by name, so they don't have to guess from version numbers:

```json
{ "required_capabilities": ["actors.identity"] }
```

A hard requirement that is missing disables the mod with `FX-E111`. For a soft requirement, check at runtime:

```lua
if fablex.has("actors.events") then
  -- Pass a filter: an unfiltered actor.* subscription logs a warning.
  fablex.events.on("actor.spawned", { templates = { "guard" } }, on_spawn)
end
```

From Rust use `host.has_capability("actors.events")`. The full list is in the [capability flags reference](/reference/abi-sdk-lua/#capability-flags).

## Content rating

If your mod contains mature content, say so in the manifest with `"content_rating": "mature"`. FableExt doesn't filter on it. `fablex check` lists mature mods, and MO2 and Vortex show the label so players know what they installed. Otherwise leave it out (the default is `general`).
