---
title: "Tier 3: Native C/Rust Plugins"
description: "Author versioned #[repr(C)] DLL plugins using fablex-sdk (Rust) or sdk-types/fablex_sdk.h (C11 / C++17)."
---

Tier 3 is built for high-frequency hooks, custom ImGui overlays, and native data structures. Native plugins ship as `plugins/<name>.dll` and export a single C ABI symbol: `fablex_plugin_entry`.

:::note[Game structs: never hard-code offsets]
Read and write game objects through field IDs (`resolve_field`, see [Address Library: fields](/reference/address-library/#fields-field_offset-ids)), and list them in `requires_ids`. Raw offsets are unsupported: they silently break on the next game patch. `fablex check` warns about plugins that look like they use them (`FX-E305`). Find types and fields with the [Game Object Explorer](/reference/explorer/).
:::

## Option A: Rust with `fablex-sdk`

Use `fablex-sdk` to get safe wrappers (`HostApi`, domain queries that return `Option`, co-saves, layered TOML config) and automatic `std::panic::catch_unwind` FFI protection via `export_fablex_plugin!`. Only `on_register` receives the host; keep a `KeptHost` there to use it from later callbacks. This example also uses `serde_json` (add it to `Cargo.toml`):

```rust
use fablex_sdk::{export_fablex_plugin, FablexLogLevel, FablexPlugin, HostApi, KeptHost, SdkError};

const MOD_ID: &str = "hero-morph-unlocker";

#[derive(Default)]
struct HeroMorphPlugin {
    host: Option<KeptHost>,
}

impl FablexPlugin for HeroMorphPlugin {
    fn mod_id(&self) -> &str {
        MOD_ID
    }

    fn on_register(&mut self, host: &HostApi<'_>) -> Result<(), SdkError> {
        host.log(FablexLogLevel::Info, "Registering hero morph plugin")?;
        if host.has_capability("bodies.assign") {
            host.log(FablexLogLevel::Info, "This build can assign body meshes")?;
        }
        self.host = Some(host.keep()?);
        Ok(())
    }

    fn on_world_ready(&mut self) -> Result<(), SdkError> {
        if let Some(host) = &self.host {
            host.api()?
                .emit_event("hero-morph-unlocker.ready", &serde_json::json!({ "ok": true }))?;
        }
        Ok(())
    }
}

export_fablex_plugin!(HeroMorphPlugin);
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

Include the generated header [`fablex_sdk.h`](/reference/abi-sdk-lua/#c-abi-header-fablex_sdkh) (verified for both `-std=c11` and `-std=c++17` in CI). Always validate `struct_size` and `abi_major` / `abi_minor` before dereferencing host or domain vtables:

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
    if (!host || host->struct_size < sizeof(struct FablexHostApi)) {
        return FablexStatus_ErrAbiMismatch;
    }
    g_host = host;

    if (host->query_domain) {
        const void* econ = host->query_domain(
            host->host_ctx,
            FABLEX_DOMAIN_ECONOMY,
            FABLEX_DOMAIN_VERSION_EXPERIMENTAL_0_1
        );
        (void)econ;
    }
    return FablexStatus_Ok;
}

FABLEX_EXPORT FablexStatus fablex_plugin_entry(
    const struct FablexHostApi* host,
    struct FablexPluginVTable* out_vtable
) {
    (void)host;
    if (!out_vtable || out_vtable->struct_size < sizeof(struct FablexPluginVTable)) {
        return FablexStatus_ErrInvalidArg;
    }
    out_vtable->abi_major = FABLEX_ABI_MAJOR;
    out_vtable->abi_minor = FABLEX_ABI_MINOR;
    out_vtable->mod_id = (struct FablexStr){ (const uint8_t*)"c_sample_plugin", 15 };
    out_vtable->on_register = on_register;
    return FablexStatus_Ok;
}
```

> **SEH Attribution (`FX-E405`):** Every call from `fablex-stage` into your DLL runs inside an MSVC C `__try`/`__except` shim. Logical `FablexStatus::Err*` returns (`FX-E406`) are logged safely, whereas hardware faults (`STATUS_ACCESS_VIOLATION`) are attributed to your `mod_id` before `fablex-crashwatch.exe` captures a `crash_report_<timestamp>.zip`.
