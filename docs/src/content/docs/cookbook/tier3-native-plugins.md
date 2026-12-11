---
title: "Tier 3: Native C/Rust Plugins"
description: "Author versioned #[repr(C)] DLL plugins using fablex-sdk (Rust) or sdk-types/fablex_sdk.h (C11 / C++17)."
---

Tier 3 is built for high-frequency hooks, custom ImGui overlays, and native data structures. Native plugins ship as `plugins/<name>.dll` and export a single C ABI symbol: `fablex_plugin_entry`.

:::note[Game structs: never hard-code offsets]
Read and write game objects through field IDs (`resolve_field`, see [Address Library: fields](/reference/address-library/#fields-field_offset-ids)), and list them in `requires_ids`. Raw offsets are unsupported: they silently break on the next game patch. `fablex check` warns about plugins that look like they use them (`FX-E305`). Find types and fields with the [Game Object Explorer](/reference/explorer/).
:::

## Option A: Rust with `fablex-sdk`

Use `fablex-sdk` to get safe wrappers (`HostApi`, `Option<&dyn ...>` domain queries, `CoSaveStore`, layered TOML config) and automatic `std::panic::catch_unwind` FFI protection via `export_fablex_plugin!`:

```rust
use fablex_sdk::{
    export_fablex_plugin, FablexPlugin, FablexStatus, HostApi, PluginResult,
};

#[derive(Default)]
struct HeroMorphPlugin;

impl FablexPlugin for HeroMorphPlugin {
    const MOD_ID: &'static str = "hero_morph_unlocker";

    fn on_register(&mut self, host: &HostApi) -> PluginResult<()> {
        host.log_info(Self::MOD_ID, "Registering hero morph plugin")?;
        if let Some(character) = host.character_domain() {
            let _ = character; // Query 0.x-experimental Character vtable safely
        }
        Ok(())
    }

    fn on_world_ready(&mut self, host: &HostApi) -> PluginResult<()> {
        let _ = host.emit_event("hero_morph:ready", r#"{"ok":true}"#);
        Ok(())
    }
}

export_fablex_plugin!(HeroMorphPlugin);
```

## Option B: C11 / C++17 with `sdk-types/fablex_sdk.h`

Include the generated header [`fablex_sdk.h`](/reference/abi-sdk-lua/#c-abi-header-fablex_sdkh) (verified for both `-std=c11` and `-std=c++17` in CI). Always validate `struct_size` and `abi_major` / `abi_minor` before dereferencing host or domain vtables:

```c
#include "fablex_sdk.h"
#include <stddef.h>

static const FablexHostApi* g_host = NULL;

static enum FablexStatus on_register(void* plugin_ctx, const struct FablexHostApi* host) {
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

__declspec(dllexport) enum FablexStatus fablex_plugin_entry(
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
