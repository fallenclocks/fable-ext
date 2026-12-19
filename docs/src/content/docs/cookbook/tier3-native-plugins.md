---
title: "Native C/C++/Rust Plugins"
description: "Author versioned native DLL plugins using fablex-sdk (Rust), sdk-types/fablex.hpp (C++17) or sdk-types/fablex_sdk.h (C11)."
---

Tier 3 is built for high-frequency hooks, custom ImGui overlays, and native data structures. Native plugins ship as `plugins/<name>.dll` and export a single C ABI symbol: `fablex_plugin_entry`.

:::note[Game structs: never hard-code offsets]
Read and write game objects through field IDs (`resolve_field`, see [Address Library: fields](/reference/address-library/#fields-field_offset-ids)), and list them in `requires_ids`. Raw offsets are unsupported: they silently break on the next game patch. `fablex check` warns about plugins that look like they use them (`FX-E305`). Find types and fields with the [Game Object Explorer](/reference/explorer/).
:::

## Option A: Rust with `fablex-sdk`

Use `fablex-sdk` to get safe wrappers (`HostApi`, domain queries that return `Option`, co-saves, layered TOML config) and automatic `std::panic::catch_unwind` FFI protection via `export_fablex_plugin!`. Only `on_register` receives the host; keep a `KeptHost` there to use it from later callbacks. This example also uses `serde_json` (add it to `Cargo.toml`):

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

The lifecycle callbacks are `on_register(host)`, `on_world_pre_init()`, `on_world_ready()`, `on_tick(dt_seconds)` and `on_unload()`; each one you leave out does nothing. The [Rust tutorial](/tutorials/first-rust-mod/) builds a complete plugin, with config, co-saves and tests, step by step.

## Option B: C++17 with `sdk-types/fablex.hpp`

`fablex.hpp` is a header-only C++17 wrapper over the C API (MIT, like the rest of the SDK). `FABLEX_PLUGIN(MyPlugin, "my-mod")` writes the entry point and the ABI checks; your class derives from `fablex::Plugin` and gets a `fablex::Host` for logging, events (with lambdas), settings, co-save data and address IDs. Each host call checks the host table's `struct_size` first, so a newer header on an older FableExt fails cleanly. `fablex new my-mod --lang cpp` sets up a CMake project with it; the [C++ tutorial](/tutorials/first-cpp-mod/) walks through one.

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

Include the generated header [`fablex_sdk.h`](/reference/abi-sdk-lua/#c-abi-header-fablex_sdkh) (verified for both `-std=c11` and `-std=c++17` in CI). This sample is plain C11; C++ authors should use `fablex.hpp` (Option B, or the [C++ tutorial](/tutorials/first-cpp-mod/)). Host and plugin tables grow by appending functions, so check `abi_major` once in the entry function and, before using a host function, check that `struct_size` reaches it (here `log`, via `offsetof`). Do not compare against `sizeof(struct FablexHostApi)`: that would reject a perfectly good older FableExt that lacks functions you never call.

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

The RPG domain vtables (`query_domain`) are parked: the host returns `NULL` for every domain, so do not build on them. See [RPG domains](/reference/rpg-domains/).

> **Errors and crashes (`FX-E406`, `FX-E405`):** Every call from `fablex-stage` into your DLL (lifecycle callbacks, `on_tick`, `run_on_frame_thread`, event subscribers, interface invocations, pipeline handlers, and lease callbacks) runs inside a C `__try`/`__except` shim and is timed for `perf`. A `FablexStatus::Err*` return is logged (`FX-E406`) and counts as a strike against your mod, the same as a Lua error: repeated strikes suspend your plugin's callbacks for a while, then quarantine them for the session, and the DLL stays loaded (see [Strikes, suspension and quarantine](/cookbook/tier2-lua-scripting/#strikes-suspension-and-quarantine)). A hardware fault (`STATUS_ACCESS_VIOLATION`) is never swallowed: it is attributed to your `mod_id` (`FX-E405`) and the game crashes, and `fablex-crashwatch.exe` captures a `crash_report_<timestamp>.zip`. If the game's own handler catches the fault and keeps running, the blame is dropped (`FX-W405`).

## Threading and `run_on_frame_thread`

All plugin lifecycle callbacks, event subscribers, pipeline handlers, lease callbacks, and `on_tick` run on FableExt's **frame thread** (one callback at a time). Native function detours (`hook_install`) run on whichever game thread invokes the hooked function.

Do slow work (network calls, file I/O, heavy computation) on a worker thread you own, then hand the result back to the frame thread with `run_on_frame_thread`:

- **Callable from any thread:** `log`, `run_on_frame_thread` (plus `KeptHost::run_on_frame_thread` in Rust), and the read-only queries `resolve_id`, `resolve_field`, `get_build_info`, `get_config_toml`, `has_capability`, `query_interface` and `query_domain`. Calling `emit_event` from another thread queues delivery onto the frame thread instead of calling subscribers on your worker thread.
- **Frame thread only:** every other `FablexHostApi` function (`cosave_*`, `lease_*`, `morph_*`, `pipeline_*`, `actuate`, `call_interface`, etc.). Calling one of these from another thread returns `FablexStatus::ErrConflict`.
- Queued callbacks run in FIFO order per plugin at the start of the next tick through the same crash guard and timing as `on_tick`. If a plugin's queue fills up, `run_on_frame_thread` returns `FablexStatus::ErrQuotaExceeded`. Any callbacks still queued when a plugin unloads, is quarantined, or is hot-reloaded — or when the game shuts down — are dropped without running.

## Helper DLLs and Runtime Linkage

If your native plugin depends on extra DLLs, place them **next to your plugin DLL** inside `FableExtMods/<mod_id>/plugins/`. FableExt loads plugins via `LoadLibraryExW` with `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS`, so your plugin's own folder is searched first regardless of the game's working directory — never ask players to copy DLLs into the game root.

- **Unique helper DLL names:** Windows matches DLL imports by **file name** against modules already loaded in the process. If two mods ship different versions of a DLL with the same name (for example `zlib.dll` or `fmt.dll`), both mods receive whichever one loaded first. Give any helper DLL a mod-specific name (such as `<mod_id>_helper.dll`) or link third-party libraries statically.
- **Link the Visual C++ runtime statically:** Build C++ plugins with `/MT` (`CMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded`) and Rust plugins with `-C target-feature=+crt-static`. `fablex check` inspects every plugin's PE64 import table, reports missing helper DLLs (`FX-E406`), and warns (`FX-W406`) if your plugin dynamically imports `VCRUNTIME140*.dll` or `MSVCP140*.dll` so players without the VC++ redistributable do not hit Windows error 126.
