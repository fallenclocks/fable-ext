---
title: "Native C/C++/Rust plugins"
description: "Write native DLL plugins with fablex-sdk (Rust), sdk-types/fablex.hpp (C++17) or sdk-types/fablex_sdk.h (C11)."
---

Use a Tier 3 plugin for hooks that run very often, your own ImGui overlays, and native data structures. It ships as `plugins/<name>.dll` and exports one C function, `fablex_plugin_entry`.

:::note[Game structs: never hard-code offsets]
Read and write game objects through field IDs (`resolve_field`, see [Address Library: fields](/reference/address-library/#fields-field_offset-ids)), and list them in `requires_ids`. Raw offsets are unsupported, because the next game patch breaks them without any error. `fablex check` warns about plugins that look like they use them (`FX-E305`). You can find types and fields with the [Game object explorer](/reference/explorer/).
:::

To read keys and the mouse, see [Input for native plugins](/reference/plugin-input/).

## Option A: Rust with `fablex-sdk`

`fablex-sdk` gives you safe wrappers (`HostApi`, domain queries that return `Option`, co-saves, layered TOML config), and `export_fablex_plugin!` catches panics (`std::panic::catch_unwind`) before they reach the game. Only `on_register` receives the host, so keep a `KeptHost` there to use it from later callbacks. This example also uses `serde_json` (add it to `Cargo.toml`):

```rust
use fablex_sdk::{export_fablex_plugin, FablexLogLevel, FablexPlugin, HostApi, KeptHost, SdkError};

const MOD_ID: &str = "hello-native";

#[derive(Default)]
struct HelloNativePlugin {
    host: Option<KeptHost>,
}

impl FablexPlugin for HelloNativePlugin {
    fn mod_id(&self) -> &str {
        MOD_ID
    }

    fn on_register(&mut self, host: &HostApi<'_>) -> Result<(), SdkError> {
        host.log(FablexLogLevel::Info, "Registering hello-native")?;
        if host.has_capability("bodies.assign") {
            host.log(FablexLogLevel::Info, "This build can assign body meshes")?;
        }
        self.host = Some(host.keep()?);
        Ok(())
    }

    fn on_world_ready(&mut self) -> Result<(), SdkError> {
        if let Some(host) = &self.host {
            host.api()?
                .emit_event("hello-native.ready", &serde_json::json!({ "ok": true }))?;
        }
        Ok(())
    }
}

export_fablex_plugin!(HelloNativePlugin);
```

The lifecycle callbacks are `on_register(host)`, `on_world_pre_init()`, `on_world_ready()`, `on_tick(dt_seconds)` and `on_unload()`. Each one you leave out does nothing. If the mod also has Lua scripts, they start after `on_register`. Starting, reloading or stopping them leaves the plugin's event subscriptions, hooks, pipeline handlers and leases in place.

Two of them are easy to get wrong:

- **Read save data in `on_world_ready`.** In `on_register` it is too early. Plugins load before the main menu, when no save is loaded, so `cosave` has nothing yet. `on_world_ready` runs after each save the player loads. If the plugin is suspended for its errors at that moment, the call comes when it runs again.
- **`on_unload` does not run when the player closes the game.** It runs only when FableExt unloads the plugin while the process goes on, as at the end of a `fablex run` session. To write a file when the game closes, subscribe to [`fablex.game.closing`](/reference/abi-sdk-lua/#events-fableext-sends) in `on_register`. A crash does not send it, so keep progress in the co-save as you go.

To call a plugin from the Lua scripts of the same mod, or hand it heavy work without making the game wait, see [Combine patches, Lua and Rust in one mod](/cookbook/combine-patches-lua-and-rust/).

A script or an overlay window can show how the plugin is doing: [`fablex.mod.plugin_state`](/reference/lua/mod/#fablexmodplugin_state) returns `"running"`, `"suspended"`, `"quarantined"` or `"disabled"`.

The [Rust tutorial](/tutorials/first-rust-mod/) builds a complete plugin, with config, co-saves and tests, step by step.

## Option B: C++17 with `sdk-types/fablex.hpp`

`fablex.hpp` is a header-only C++17 wrapper over the C API (MIT, like the rest of the SDK). `FABLEX_PLUGIN(MyPlugin, "my-mod")` writes the entry point and the ABI checks. Your class derives from `fablex::Plugin` and gets a `fablex::Host` for logging, events (with lambdas), settings, co-save data and address IDs. Each host call checks the host table's `struct_size` first, so a newer header on an older FableExt gives you an error and not a crash. `fablex new my-mod --lang cpp` sets up a CMake project with it, and the [C++ tutorial](/tutorials/first-cpp-mod/) walks through one.

```cpp
#include "fablex.hpp"

class Hello : public fablex::Plugin {
 public:
  void on_register(fablex::Host& host) override { host.info("Hello!"); }
  void on_tick(float) override { /* every frame */ }
};
FABLEX_PLUGIN(Hello, "hello-mod")
```

## Option C: C11 / C++17 with `sdk-types/fablex_sdk.h` only

Include the generated header [`fablex_sdk.h`](/reference/abi-sdk-lua/#c-abi-header-fablex_sdkh) (CI checks it with both `-std=c11` and `-std=c++17`). This sample is plain C11. For C++, use `fablex.hpp` (Option B, or the [C++ tutorial](/tutorials/first-cpp-mod/)). Host and plugin tables grow when functions are added at the end, so check `abi_major` once in the entry function and, before using a host function, check that `struct_size` reaches it (here `log`, via `offsetof`). Do not compare against `sizeof(struct FablexHostApi)`. That would reject an older FableExt that works fine and only lacks functions you never call.

```c
#include "fablex_sdk.h"
#include <stddef.h>

#ifdef _WIN32
#define FABLEX_EXPORT __declspec(dllexport)
#else
#define FABLEX_EXPORT __attribute__((visibility("default")))
#endif

static const struct FablexHostApi* g_host = NULL;

static FablexStatus on_register(void* plugin_ctx, const struct FablexHostApi* host) {
    (void)plugin_ctx;
    if (!host || host->struct_size < offsetof(struct FablexHostApi, log) + sizeof(host->log)) {
        return FablexStatus_ErrAbiMismatch;
    }
    g_host = host;

    /* Check the table reaches has_capability before calling it. */
    if (host->struct_size >= offsetof(struct FablexHostApi, has_capability) + sizeof(host->has_capability) &&
        host->has_capability) {
        const char name[] = "bodies.assign";
        struct FablexStr cap = { (const uint8_t*)name, sizeof(name) - 1 };
        if (host->has_capability(host->host_ctx, cap)) {
            const char msg[] = "This build can assign body meshes";
            struct FablexStr id = { (const uint8_t*)"c_sample_plugin", 15 };
            struct FablexStr text = { (const uint8_t*)msg, sizeof(msg) - 1 };
            host->log(host->host_ctx, id, FablexLogLevel_Info, text);
        }
    }
    return FablexStatus_Ok;
}

FABLEX_EXPORT FablexStatus fablex_plugin_entry(
    const struct FablexHostApi* host,
    struct FablexPluginVTable* out_vtable
) {
    if (!host || !out_vtable || out_vtable->struct_size < sizeof(struct FablexPluginVTable)) {
        return FablexStatus_ErrInvalidArg;
    }
    if (host->abi_major != FABLEX_ABI_MAJOR) {
        return FablexStatus_ErrAbiMismatch;
    }
    out_vtable->abi_major = FABLEX_ABI_MAJOR;
    out_vtable->abi_minor = FABLEX_ABI_MINOR;
    out_vtable->mod_id = (struct FablexStr){ (const uint8_t*)"c_sample_plugin", 15 };
    out_vtable->on_register = on_register;
    return FablexStatus_Ok;
}
```

The RPG domain vtables (`query_domain`) are parked. The host returns `NULL` for every domain, so do not build on them. See [RPG domains](/reference/rpg-domains/).

> **Errors and crashes (`FX-E406`, `FX-E405`):** Every call from `fablex-stage` into your DLL runs inside a C `__try`/`__except` shim. If it returns a `FablexStatus::Err*`, that is logged (`FX-E406`) and counts as a strike against your mod, the same as a Lua error. Repeated strikes suspend your plugin's callbacks for a while, then quarantine them for the session, and the DLL stays loaded (see [Strikes, suspension and quarantine](/cookbook/tier2-lua-scripting/#strikes-suspension-and-quarantine)). While a plugin is suspended, or its mod is off for the loaded save (`FX-E409`), it also gets no events, and tasks from `run_on_frame_thread` wait until it runs again. The Rust SDK and `fablex.hpp` write the text of a panic or exception to the log, also when it happens in an event handler or another callback that returns no status. A hardware fault (`STATUS_ACCESS_VIOLATION`) is different: FableExt blames your `mod_id` (`FX-E405`) and lets the game crash. It then writes a `crash_report_<timestamp>.zip`, which includes a `crash.dmp` only if the optional `fablex-crashwatch.exe` is installed. If the game's own handler catches the fault and keeps running, the blame is dropped (`FX-W405`).

## Helper DLLs and runtime linkage

If your plugin needs extra DLLs, put them **next to your plugin DLL** inside `FableExtMods/<mod_id>/plugins/`. Never ask players to copy DLLs into the game root. FableExt loads plugins via `LoadLibraryExW` with `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS`, so Windows searches your plugin's own folder first, whatever the game's working directory is.

- **Unique helper DLL names:** Windows matches DLL imports by **file name** against modules that are already loaded. If two mods ship different versions of a DLL with the same name (for example `zlib.dll` or `fmt.dll`), both get whichever one loaded first. Give a helper DLL a name of its own (such as `<mod_id>_helper.dll`) or link third-party libraries statically.
- **Link the Visual C++ runtime statically:** Build C++ plugins with `/MT` (`CMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded`) and Rust plugins with `-C target-feature=+crt-static`. `fablex check` inspects every plugin's PE64 import table, reports missing helper DLLs (`FX-E406`), and warns (`FX-W406`) if your plugin dynamically imports `VCRUNTIME140*.dll` or `MSVCP140*.dll` so players without the VC++ redistributable do not hit Windows error 126.
