# ARCHITECTURE_HANDOFF.md — FableExt (`fable-ext`)

> **Context for Implementers & Reviewers:** This document specifies the pre-launch architecture and AI-accelerated implementation roadmap for **FableExt (`fable-ext`)**, an open-source modding framework and script extender targeting **Fable (2027)** on **Windows PC (Steam)** (launching February 23, 2027, with Premium Early Access on February 18, 2027). Fable runs on Playground Games' adapted **ForzaTech** engine (DirectX 12, 135 GB SSD footprint). The project lives in its own standalone repository (`C:\dev\fable-ext`), carrying forward architectural patterns from `backlot` while prioritizing strict engine isolation, **Mod Organizer 2 (MO2)** + **Nexus Mods** compatibility, an accessible multi-tier authoring model, deep RPG domain exposure, and industrial-grade fault isolation.

---

## 1. Mission & Architectural Invariants

1. **Steam-First Windows x64 Target (Plus Steam Deck / Proton Support):** We target the Steam release exclusively. A thin, interchangeable Win32 DLL proxy shim (`version.dll` primary, `winhttp.dll` fallback) loads `FableExtMods/_bin/fablex_core.dll` via a **deferred post-loader-lock bootstrap**, avoiding `DllMain` deadlocks while remaining cleanly compatible with Steam AppID launch flows and MO2 USVFS virtualization. On **Steam Deck / SteamOS / Proton** (Linux), native Windows DLL proxies require an explicit Wine DLL override in Steam Launch Options (`WINEDLLOVERRIDES="version=n,b" %command%`, or `WINEDLLOVERRIDES="winhttp=n,b" %command%` when using the `winhttp.dll` fallback).
2. **Strict Engine & OS Isolation:** Core orchestration, manifest validation, load-order solving, conflict resolution, scripting, and CLI tooling (`fablex-abi`, `forzatech-formats`, `fablex-sdk`, `fablex-bridge-api`, `fablex-scene`, `fablex-script`, `fablex-cli`) never import Windows APIs, DirectX 12 types, memory addresses, or game memory APIs directly. Furthermore, `fablex-scene` and `fablex-script` operate on an engine-agnostic `DataDocument` DOM with zero dependency on `forzatech-formats`. All game and OS interaction lives in `forzatech-bridge` behind the OS-agnostic `fablex-bridge-api` trait boundary.
3. **Three-Tier Mod Authoring Ergonomics:** Creators on Nexus Mods can build at their preferred complexity level without fighting a C++/Rust compiler unless they need low-level native plugins:
   - **Tier 1 (Zero-Code):** Virtual asset overrides (`assets/`) + declarative composable `.bxml` / data-table diffs (`patches/*.patch.json`).
   - **Tier 2 (Embedded Scripting):** Hot-reloadable **Lua 5.4** scripts (`scripts/*.lua`) running in isolated per-mod sandboxed `mlua` VMs with memory/CPU quotas and generated LuaLS autocomplete.
   - **Tier 3 (Native C ABI):** Versioned pure `#[repr(C)]` DLL plugins (`plugins/*.dll`) communicating via `fablex-abi` COM-style capability vtables (callable from Rust, C, or C++).
4. **Broad, Capability-Gated RPG Exposure & Co-Save Safety:** Expose maximum surface area across character meshes/morphs, UI/HUD, economy/shops, NPC social memory, combat/magic, and world/quests via versioned capability queries (`query_domain(id, min_ver)` wrapped as `Option<&dyn ...>` in Rust and `fablex.domains.*` in Lua). All six RPG domain schemas remain **`0.x-experimental`** until verified against the Feb 18 Steam binary. Modded RPG state persists via non-destructive **save-adjacent sidecar co-saves** (`<save_slot>.fablex`) keyed by namespaced IDs (`mod_id:slug`).
5. **MO2 & Nexus Mods First-Class Interoperability (Plus Standalone Fallback):**
   - Runs cleanly under MO2's USVFS without double-virtualization deadlocks, dirtying mod folders on config edits, or breaking on Steam relaunches.
   - Supports standard Nexus Mods archive conventions, FOMOD installers, MO2 `IPluginDiagnose` conflict/warning integration (`fablex_diagnose.py`), and a companion MO2 Python plugin (`game_fable.py`).
   - Gracefully falls back to deterministic manifest-based load order when `fablex_load_order.json` is absent (for Vortex and manual Nexus users).
6. **Mod-Scoped Fault Isolation, Attribution & Docs-as-Code:** Tier 2 Lua errors are quarantined per-mod in-process; Tier 3 native hardware faults are deterministically attributed at the FFI boundary via C SEH guards and captured safely by an out-of-process crash watcher before failing fast. Every public SDK surface ships with generated typed IDE definitions and runnable cookbook examples.
7. **Non-Destructive Runtime Overrides & Clean IP:** Base game archives are never modified on disk, and no proprietary game binaries, assets, or decryption keys are committed to the repository.

---

## 2. Repository & Workspace Topology (`C:\dev\fable-ext`)

```text
fable-ext/
├── Cargo.toml                  # Workspace root & shared dependency versions
├── schemas/
│   ├── manifest.schema.json    # Canonical mod manifest contract (JSON Schema Draft 2020-12)
│   ├── patch.schema.json       # Composable .bxml / data-table diff contract
│   └── load_order.schema.json  # IPC contract between MO2 plugin, CLI, and fablex-stage
├── docs/                       # Static Astro 7.4 + Starlight 0.43 site for Cloudflare Pages
│   ├── ARCHITECTURE_HANDOFF.md # This specification
│   ├── .node-version           # Node.js 22 pin for Cloudflare Pages & CI
│   ├── package.json            # astro 7.4, @astrojs/starlight 0.43, starlight-links-validator 0.27
│   ├── package-lock.json       # Deterministic lockfile for npm ci
│   ├── astro.config.mjs        # output: 'static' (no SSR adapter) + Starlight + link validation
│   ├── tsconfig.json           # TypeScript strict config for Astro content collections
│   ├── wrangler.toml           # Cloudflare Pages pages_build_output_dir = "dist"
│   ├── scripts/
│   │   └── sync-static.mjs     # Syncs schemas/*.schema.json -> docs/public/schemas/ pre-build
│   ├── public/
│   │   └── _headers            # Cloudflare Pages security & immutable asset cache headers
│   └── src/
│       ├── content.config.ts   # Astro Content Layer API (docsLoader + docsSchema)
│       └── content/docs/
│           ├── index.mdx       # Landing page
│           ├── getting-started/# Installation, fablex new, MO2/Nexus, Steam Deck / Proton
│           ├── cookbook/       # Tier 1 patches/assets, Tier 2 Lua 5.4, Tier 3 native, RPG recipes
│           ├── reference/      # FX-E* error catalog, CLI, JSON Schemas, ABI/Lua API, 6 RPG domains
│           └── architecture/   # Workspace DAG, USVFS/DirectStorage, fault isolation & SEH
├── sdk-types/
│   ├── fablex_api.lua          # Generated LuaLS type stubs for VS Code autocomplete
│   └── fablex_sdk.h            # Generated C header for Tier 3 native plugins (from fablex-abi)
├── mo2-plugin/                 # Companion Mod Organizer 2 Python integration
│   ├── game_fable.py           # MO2 IPluginGame (Steam detection, USVFS Steam guard, nxm://, save isolation)
│   ├── fablex_mo2_sync.py      # Exports MO2 priority order + real mod paths -> fablex_load_order.json
│   └── fablex_diagnose.py      # MO2 IPluginDiagnose (wraps `fablex check --json` for conflicts/errors/crashes)
├── tests/
│   ├── dummy-dx12-host/        # Win32/DX12 (WARP-capable) host exe for pre-launch proxy/HDR/SEH/reload CI
│   └── e2e/                    # Opaque-box 4-tier E2E verification suite
└── crates/
    ├── fablex-abi/             # Pure #[repr(C)] ABI structs, handles, & COM-style domain vtables (no heavy deps)
    ├── forzatech-formats/      # Phase 0 pure binary parsers/writers (.modelbin, .swatchbin, .materialbin, .shaderbin, .bxml, .str, .zip/.minizip, .slt)
    ├── fablex-sdk/             # Safe Rust wrapper traits over fablex-abi, config/keybind/co-save helpers
    ├── fablex-bridge-api/      # OS/engine-agnostic EngineBridge + FableRpgBridge traits + MockEngineBridge
    ├── fablex-scene/           # VFS overlay registry, patch conflict/merge engine, load-order solver, rollback log
    ├── fablex-script/          # Tier 2 Lua 5.4 (mlua) per-mod sandboxed VM host, quotas, event bus, LuaLS codegen
    ├── forzatech-bridge/       # Windows x64 DX12 + ForzaTech adapter (VFS hooks, DX12 overlay, static multiplexers, recon)
    ├── fablex-proxy/           # Thin interchangeable Win32 proxy shim (version.dll / winhttp.dll) + entry hook
    ├── fablex-stage/           # fablex_core.dll orchestrator, 3-tier loader, C SEH guard, crash watcher, hot-reload
    └── fablex-cli/             # Unified CLI (`fablex new`, `fablex check`, `fablex inspect`, `fablex pack`, `fablex codegen`)
```

### Dependency Direction (Strict DAG — Zero Circular Edges, Zero OS/Engine Leakage into Core)
- `fablex-abi` → *(zero internal workspace dependencies; zero OS/scripting deps)*
- `forzatech-formats` → *(zero internal workspace dependencies; pure byte-slice parsers + SQLite `.slt` inspector; zero `unsafe`)*
- `fablex-sdk` → `fablex-abi`
- `fablex-bridge-api` → `fablex-abi`, `fablex-sdk`
- `fablex-scene` → `fablex-abi`, `fablex-sdk`, `fablex-bridge-api` *(zero `forzatech-formats` dependency)*
- `fablex-script` → `fablex-abi`, `fablex-sdk`, `fablex-bridge-api`, `fablex-scene` *(zero `forzatech-formats` dependency)*
- `forzatech-bridge` *(Windows x64 runtime gated via `cfg(windows)`)* → `fablex-abi`, `fablex-bridge-api`, `forzatech-formats`
- `fablex-proxy` *(Windows x64 runtime gated via `cfg(windows)`)* → *(minimal Win32 FFI; dynamically loads `FableExtMods/_bin/fablex_core.dll`)*
- `fablex-stage` *(Windows x64 runtime gated via `cfg(windows)`)* → `fablex-abi`, `fablex-sdk`, `fablex-bridge-api`, `fablex-scene`, `fablex-script`, `forzatech-bridge`
- `fablex-cli` *(cross-platform)* → `fablex-abi`, `fablex-sdk`, `forzatech-formats`, `fablex-bridge-api`, `fablex-scene`, `fablex-script`

> **Isolation Verification:** `fablex-scene`, `fablex-script`, `fablex-bridge-api`, `fablex-sdk`, `fablex-abi`, `forzatech-formats`, and `fablex-cli` compile and run full test suites cleanly on both Windows and Linux CI without importing Win32, DirectX 12, or game memory code.

---

## 3. MO2 & Nexus Mods Integration Contract

### 3.1 Standardized Mod Staging Layout (Nexus-Friendly)
MO2's `game_fable.py` sets `dataDirectory` strictly to `<SteamGameRoot>\FableExtMods\` (matching SKSE64 / RED4ext conventions: the framework shim + `_bin/` install once, and no mod archive can accidentally overwrite root game binaries). Every Nexus Mods archive packages `<mod_id>/...` (with `ModDataChecker` automatically unwrapping nested `FableExtMods/<mod_id>/...` folders), virtualized cleanly into `<SteamGameRoot>\FableExtMods\`:

```text
<SteamGameRoot>/
├── FableExtMods/                 # <-- MO2 dataDirectory (USVFS virtualized root)
│   ├── <mod_id>/
│   │   ├── manifest.json         # Validated against manifest.schema.json (semver + [a-z0-9_-]+)
│   │   ├── config.defaults.toml  # Immutable mod defaults shipped in the mod archive
│   │   ├── assets/               # Tier 1: Virtual overrides mirroring game Media\... paths
│   │   ├── patches/              # Tier 1: Declarative composable diffs (*.patch.json)
│   │   ├── scripts/              # Tier 2: Hot-reloadable Lua 5.4 scripts (*.lua)
│   │   └── plugins/              # Tier 3: Optional native C-ABI DLLs (*.dll)
│   ├── _bin/
│   │   ├── fablex_core.dll       # fablex-stage runtime loaded by the thin proxy shim
│   │   └── fablex-crashwatch.exe # Out-of-process crash minidump + bundle packager
│   ├── _config/
│   │   └── <mod_id>.toml         # User overrides (newly created -> MO2 Overwrite/_config/)
│   ├── _runtime/
│   │   ├── cache/                # Pre-merged .bxml / table artifacts materialized at boot
│   │   ├── logs/                 # Structured JSONL logs + recon.log
│   │   └── crash_reports/        # Self-contained crash_report_<timestamp>.zip bundles
│   └── fablex_load_order.json    # Written by MO2 plugin into Overwrite/fablex_load_order.json (or CLI)
└── version.dll                   # Thin fablex-proxy shim (winhttp.dll drop-in fallback available)

<FableSteamSaveDir>/              # <-- Managed by MO2 per-profile save isolation
├── <save_slot>.<ext>             # Native Fable save file
└── <save_slot>.fablex            # Sidecar co-save (auto-isolated/copied/deleted with its save by MO2)
```

> **Steam Deck / Proton Launch Options:** When launching Fable via Proton on Steam Deck or Linux desktop, Wine does not load local `version.dll` or `winhttp.dll` shims unless overridden. Set Steam Launch Options to:
> ```text
> WINEDLLOVERRIDES="version=n,b" %command%
> ```
> (Or `WINEDLLOVERRIDES="winhttp=n,b" %command%` if using the `winhttp.dll` fallback proxy.)

> **Why `config.defaults.toml` + `_config/<mod_id>.toml`?** Under MO2 USVFS, editing a file that *already exists* inside a mod folder modifies that mod's directory (so updating/reinstalling the mod wipes user settings). Writing user edits to a newly created `FableExtMods/_config/<mod_id>.toml` routes overrides cleanly into MO2's `Overwrite/_config/` across mod updates.

### 3.2 Companion MO2 Plugin (`mo2-plugin/`)
- **Steam Storefront, Scoped `dataDirectory` & USVFS Launch Guard (`game_fable.py`):** Auto-discovers Fable via Steam AppID / registry and `libraryfolders.vdf`; points MO2's `dataDirectory` to `<SteamGameRoot>\FableExtMods\` with a `ModDataChecker` normalizing both `<mod_id>/` and `FableExtMods/<mod_id>/` archives plus FOMOD installers; registers `nxm://` (`fable` / `fable2027`); enables per-profile save isolation (automatically managing save-adjacent `<save_slot>.fablex` sidecar co-saves alongside vanilla saves); and guards against `SteamAPI_RestartAppIfNecessary` relaunching `Fable.exe` outside MO2's USVFS (via `steam_appid.txt` / MO2 Steam force-load config).
- **Load-Order Bridge (`fablex_mo2_sync.py`):** On `onAboutToRun`, reads MO2's left-pane active mod priority order and writes `fablex_load_order.json` (validated against `schemas/load_order.schema.json`) into MO2's active **profile / Overwrite** root (virtualized to `FableExtMods/fablex_load_order.json`)—never polluting the real `<SteamGameRoot>` across profile switches. Optionally records each mod's real staging directory (`real_path`) to enable reliable dev hot-reload watching.
- **Conflict & Diagnostic Bridge (`fablex_diagnose.py`):** Because mods are isolated under `FableExtMods/<mod_id>/` (allowing `fablex-scene` to inspect *all* mods for `.bxml` merging rather than letting USVFS silently hide overwritten files), MO2's native file-conflict icons will not trigger on `assets/` collisions. `fablex_diagnose.py` implements `IPluginDiagnose` and invokes `fablex check --json` to surface `fablex-scene` asset overrides, `.bxml` patch conflicts, missing `required_domains`, dependency cycles, and recent crash bundles directly in MO2's UI before launch.
- **Standalone / Vortex Fallback:** If `fablex_load_order.json` is absent at startup, `fablex-stage` computes a deterministic load order from `manifest.json` topological constraints (`dependencies`, `optional_dependencies`, `load_after`) with lexicographical tie-breaking on `mod_id`.

### 3.3 USVFS, Runtime VFS & DirectStorage Compatibility Rules
- **Hook Layering Above USVFS:** MO2 USVFS hooks `ntdll.dll` (`NtCreateFile`, `NtOpenFile`, `NtQueryDirectoryFile`, etc.). `forzatech-bridge` **never hooks `NtCreateFile`** directly and never uses raw NT syscalls.
  - **Primary VFS Strategy:** Hook **ForzaTech's internal logical asset/VFS mount layer** (where `Media\...` paths resolve before archive byte-range offsets or Windows 11 DirectStorage IoRing reads bypass `ReadFile`).
  - **OS/DirectStorage Fallback Strategy:** Where OS-level redirection is used (loose files or cached overlays), hook strictly *above* USVFS (`CreateFileW` and `IDStorageFactory::OpenFile`) so rewritten `FableExtMods/...` paths still traverse USVFS cleanly. Guard all hook bodies with a thread-local re-entrancy guard (`TL_IN_HOOK`).
- **Pre-Materialized Merged Cache (No I/O Inside File Hooks):** All `.bxml` / table merges are computed during boot and materialized into `FableExtMods/_runtime/cache/` (or held as `OverrideSource::InMemory(Arc<[u8]>)` compatible with `DSTORAGE_REQUEST_SOURCE_MEMORY`) *before* game asset streaming begins, eliminating USVFS mutex re-entrancy deadlocks.
- **USVFS-Safe File Watching:** Because `ReadDirectoryChangesW` often misses edits made inside `MO2/mods/` through a virtualized USVFS view, the hot-reloader uses a lightweight **mtime polling watcher (`PollWatcher`, 250–500ms)** over loaded mod paths (or watches `real_path` entries supplied by `fablex_mo2_sync.py`).

---

## 4. Core Crate Specifications & Key Technical Contracts

### 4.1 `crates/fablex-abi` & `crates/fablex-sdk` (Stable C ABI + Rust Ergonomics)
- **`fablex-abi` (Pure `#[repr(C)]`, Zero Heavy Deps):**
  - Defines all cross-DLL boundary types: `FablexStr { ptr: *const u8, len: usize }`, opaque `u64` handles, `FablexStatus` error codes, `struct_size: u32`, and `abi_major` / `abi_minor` negotiation.
  - **`FablexPluginVTable`:** `struct_size`, `abi_major`, `abi_minor`, `plugin_ctx`, `mod_id`, `on_register`, `on_world_pre_init`, `on_world_ready`, `on_tick(dt)`, `on_unload`.
  - **COM-Style Capability Discovery:** Instead of passing unstable Rust `&dyn` trait objects over FFI, `FablexHostApi` exposes `query_domain(domain_id: u32, min_version: u32) -> *const c_void`, returning versioned `#[repr(C)]` domain vtables (e.g., `FablexEconomyV0`). New fields append safely via `struct_size` / version bumps.
  - Auto-generates `sdk-types/fablex_sdk.h` via `cbindgen` in CI.
- **`fablex-sdk` (Rust Author Ergonomics):**
  - Wraps `fablex-abi` vtables in safe idiomatic Rust traits (`Option<&dyn ...>`), typed `config.toml` deserialization, keybind descriptors, and **Co-Save Persistence** helpers (`cosave.get(key)` / `cosave.set(key, bytes)` persisted to save-adjacent `<save_slot>.fablex` sidecars scoped by `mod_id`).

### 4.2 `crates/fablex-script` (Tier 2 — Lua 5.4 via `mlua`)
- **Single Canonical Scripting Language:** **Lua 5.4** compiled via `mlua` (`vendored`, `send`, `serialize`)—chosen over Rhai for Nexus Mods ecosystem adoption and LuaLS IDE tooling, and over LuaJIT for clean Windows MSVC builds, absence of `ffi` sandbox escapes, and reliable instruction-count hooks.
- **Per-Mod Isolated VMs:** Each Tier 2 mod receives its own dedicated `mlua::Lua` VM (~150–300 KB RAM overhead) with `io`, `os`, `package.loadlib`, and `debug` stripped.
- **Deterministic Resource Sandboxing:** Enforces per-mod RAM limits (`Lua::set_memory_limit`) and execution-step budgets (`HookTriggers::every_nth_instruction`) so runaway loops or memory leaks inside `on_tick` abort cleanly with `FX-E402` instead of freezing the game.
- **Inter-Mod Event Bus & Clean Hot-Reload:** Mods exchange structured data across VMs via a typed serializable `fablex.events` bus. On hot-reload, `fablex-stage` atomically drops the mod's old `Lua` VM, detaches its callbacks from `fablex-scene` hook multiplexers, and boots a fresh VM with zero leaked closures or global pollution.
- **IDE Stub Generation:** Exports `sdk-types/fablex_api.lua` (LuaLS / LuaCATS annotations) directly from the registered binding metadata.

### 4.3 `crates/fablex-bridge-api` & `crates/forzatech-bridge`
- **`fablex-bridge-api` (OS & Engine Agnostic):**
  - `EngineBridge` trait:
    - `build_info(&self) -> GameBuildInfo` (Steam build ID & executable version).
    - `mount_virtual_override(&self, vpath: &VPath, source: OverrideSource) -> Result<OverrideHandle>` where `OverrideSource` is `FilePath(PathBuf) | InMemory(Arc<[u8]>)`.
    - `resolve_signature(&self, pattern: &BytePattern) -> Result<usize>` (zero hardcoded RVAs in core crates).
    - `register_callback(&self, hook_point: HookPoint, priority: i32, cb: CallbackFn) -> Result<CallbackHandle>`.
    - `query_rpg_domain(&self) -> Option<&dyn FableRpgBridge>`.
  - `MockEngineBridge`: Deterministic in-memory backend for CI, headless integration tests, and offline mod development.
- **`forzatech-bridge` (Windows x64 DirectX 12 Adapter):**
  - **Static Hook Multiplexers:** Installs each inline engine detour *once* at startup and dispatches through an `ArcSwap` callback chain. Rollback, quarantine, and hot-reload atomically swap the dispatch list—never unpatching live machine code or calling `FreeLibrary` on active threads.
  - **DX12 Overlay Resilience (`FableUiBridge`):**
    - Hooks `IDXGISwapChain::Present`, `IDXGISwapChain1::Present1`, `ResizeBuffers`, `ResizeBuffers1` (releasing RTVs/resources cleanly before resize to prevent `DXGI_ERROR_DEVICE_REMOVED`), and `ID3D12CommandQueue::ExecuteCommandLists` (filtering strictly for `D3D12_COMMAND_LIST_TYPE_DIRECT`).
    - Allocates its own self-contained `ID3D12CommandAllocator`, `ID3D12GraphicsCommandList`, and shader-visible SRV descriptor heap—never mutating game command lists—for clean coexistence with Steam Overlay and ReShade.
    - Inspects `DXGI_SWAP_CHAIN_DESC1.Format` dynamically to support HDR10 (`R10G10B10A2_UNORM`) and scRGB (`R16G16B16A16_FLOAT`), rebuilding PSOs on HDR/resolution toggles.
    - Handles NVIDIA Streamline (`sl.interposer.dll`) / FSR Frame Generation wrapped swapchains via early `CreateSwapChainForHwnd` capture + dynamic backbuffer queue matching, with a guaranteed `ui.overlay_enabled = false` safe-mode switch.
    - Gates input across `WndProc`, Raw Input (`WM_INPUT` / `GetRawInputData`), and `XInput` / `GameInput` when an overlay window captures keyboard/mouse focus.
  - **Launch-Day Recon Mode (`fablex.recon = true`):** Automatically logs loaded modules, static imports, `CreateFileW` / `IDStorageFactory::OpenFile` archive paths, DX12 swapchain formats, Streamline presence, and target signature match reports to `FableExtMods/_runtime/logs/recon.log`.

### 4.4 `crates/fablex-scene` & Declarative Patch Contract (`schemas/patch.schema.json`)
- **Load-Order Solver:** Combines MO2's `fablex_load_order.json` priority order with topological constraints (`dependencies`, `optional_dependencies`, `load_after`, semver ranges, and `game_build_range`) from `manifest.schema.json`.
- **Constrained Keyed-Path `.bxml` / Table Patch Schema:**
  - Rejects fragile positional indexing (`/Items/Weapon[3]`) in favor of **attribute-keyed paths**: `Items/Weapon[@id='sword_iron']/@base_damage` (multi-attribute predicates supported via `and`).
  - Enforces `expect_matches: 1` by default (zero matches → `FX-E214`; accidental multi-match → `FX-E215` unless `"allow_multi_match": true` is explicitly declared for bulk filters).
  - Validates and coerces ForzaTech typed binary fields (`i32`, `f32`, `bool`, `vec3`, string/hash) at apply time.
  - **Composable Operation Algebra:** `set`, `add`, `multiply`, `clamp`, `append`, `prepend`, `insert_before` / `insert_after`, `upsert`, `merge_attrs`, `remove` (with `on_missing: "warn" | "error" | "skip"`), and conditional `when` guards (`mod_loaded`, `mod_not_loaded`, `build_gte`, `attr_equals`, `all`, `any`, `not`).
- **Conflict Resolution Matrix & Provenance Tracing:**
  - `add` / `multiply` + `add` / `multiply` on the same field → **Auto-composable clean merge** (applied in MO2 priority order).
  - `append` + `append` with distinct `@id` keys → **Auto-composable clean merge**.
  - `set` + `set` on the same scalar → **Last-writer-wins (LWW) by MO2 priority** with an informational override diagnostic (`FX-E205`; hard failure is reserved for explicit `exclusive` ownership policies so large Nexus load orders stay playable).
  - `assets/` whole-file override + `patches/` diff → Later patches layer cleanly on top of earlier whole-file overrides; if a later whole-file override replaces an already-patched file, emit `FX-E210`.
  - `remove` followed by another mod targeting that subtree → Emit `FX-E216` and skip cleanly.
  - Emits full per-node transformation chains (`base -> mod_a(*1.2) -> mod_b(+10)`) inspectable via `fablex inspect --trace`.
- **Transactional Rollback Log:** Atomically reverts VFS registrations, callback multiplexer entries, and Lua VM registrations if preflight or `on_world_pre_init` fails (`FX-E407`).

### 4.5 `crates/fablex-proxy` & `crates/fablex-stage` (Boot & Proxy Architecture)
- **Thin Proxy Shim (`fablex-proxy`):**
  - Primary target: **`version.dll`** (17 forwarded exports resolved from `%SystemRoot%\System32\version.dll`, zero collision with Steam Overlay, ReShade, Special K, or DLSS/FSR FrameGen).
  - Drop-in fallback build: **`winhttp.dll`** (53+ exports if Fable doesn't statically import `version.dll`). Never targets `dxgi.dll` or `dinput8.dll`. Supports optional proxy chaining (`version_chain.dll` / `winhttp_chain.dll`).
  - **Zero-Deadlock Deferred Bootstrap:** `DllMain(DLL_PROCESS_ATTACH)` calls *only* `DisableThreadLibraryCalls` and installs a lightweight early entry-point hook (EXE OEP / `GetStartupInfoW` / `SteamAPI_Init` IAT). Once OS Loader Lock is released—and synchronously *before* game archive initialization—it loads `FableExtMods/_bin/fablex_core.dll` and invokes `fablex_bootstrap()`.
- **Runtime Orchestrator (`fablex-stage`):**
  - Launches `fablex-crashwatch.exe` (out-of-process crash monitor attached via shared ring buffer + event handle).
  - Executes boot sequence: `Discover Mods` → `Read Load Order (MO2 or fallback)` → `Validate Manifests` → `Resolve Graph` → `Check Required Domains` → `Pre-Merge .bxml Patches into _runtime/cache/` → `Mount VFS Overrides` → `Boot Per-Mod Lua 5.4 VMs & Load Native Plugins` → `Bind Static Hook Multiplexers` → `Enter Tick / Polling Hot-Reload Loop`.

### 4.6 `crates/fablex-cli` & `crates/forzatech-formats`
- **`fablex-cli` (`fablex`):**
  - `fablex new <mod_id> --tier <asset|script|native>`: Scaffolds `manifest.json`, `config.defaults.toml`, sample patch/Lua/native entry point, `.luarc.json`, and `MockEngineBridge` test harness.
  - `fablex check <mods_dir> [--json]`: Validates `manifest.json`, `patches/*.patch.json`, and `fablex_load_order.json`; syntax/type-checks Lua 5.4 scripts; verifies ForzaTech asset headers; runs `fablex-scene` conflict/merge simulation (consumed by both CI and `fablex_diagnose.py`).
  - `fablex inspect <file_or_archive> [--trace]`: Dumps chunk trees, headers, `.bxml` patch provenance traces, and SQLite/`.slt` table schemas.
  - `fablex pack <mod_dir> [--fomod]`: Packages a clean, Nexus-ready `.zip` archive with optional FOMOD installer metadata.
  - `fablex codegen [--check]`: Generates and verifies `sdk-types/fablex_sdk.h` and `sdk-types/fablex_api.lua`.
- **`forzatech-formats` (Implemented in Phase 0, Zero `unsafe`, Zero Internal Deps):**
  - **Containers:** LZX-compressed `.zip` packages (recognizing ForzaTech LZX methods 21/22) and `PGZP` `.minizip` world/stream packages.
  - **3D & Rigging:** Version-tolerant `.modelbin` chunk walker & builder (`Grub`, `Modl`, `Skel`, `Mrph`, `Skin`, `Mesh`, `VLay`, `VerB`, `IndB`, `MatI`) reporting unknown tags or bumped struct versions cleanly without panicking.
  - **Textures & Shaders:** `.swatchbin` / `.pb` (`TXCB` + `TXCH`) DXGI metadata & BC1–BC7 headers, `.materialbin`, and `.shaderbin`.
  - **Data, Tables & Localization:** ForzaTech Binary XML (`.bxml`) full typed node-tree reader/writer, `.str` (`FSTR` / `LSBL` / `LSB2`) localization tables, and **SQLite/`.slt` relational database schema inspector** with clean TFIT-encryption detection (no proprietary decryption keys bundled).

---

## 5. `FableRpgBridge` — Six Capability-Gated Gameplay Domains (`0.x-experimental`)

To enable rapid post-launch bring-up without breaking core ABI stability, all six RPG domains are exposed via versioned `fablex-abi` capability queries (`query_domain(domain_id, min_ver)`) and wrapped in Rust (`Option<&dyn ...>`) and Lua (`fablex.domains.*`). Mods declare `"required_domains"` in `manifest.json` so `fablex-stage` degrades gracefully after a Steam patch.

> **Pre-Launch Stability Policy:** Core lifecycle, VFS, patch engine, Lua runtime, and co-save contracts freeze in Phase 0 (`v1`). The six RPG domain interfaces below remain explicitly tagged **`0.x-experimental`** until validated against Fable's live Steam binary on Feb 18, 2027, promoting individually to `v1` as each adapter is verified.

```rust
pub trait FableRpgBridge: Send + Sync {
    fn character(&self)  -> Option<&dyn FableCharacterBridge>  { None }
    fn ui(&self)         -> Option<&dyn FableUiBridge>         { None }
    fn economy(&self)    -> Option<&dyn FableEconomyBridge>    { None }
    fn npc_social(&self) -> Option<&dyn FableNpcSocialBridge>  { None }
    fn combat(&self)     -> Option<&dyn FableCombatBridge>     { None }
    fn world(&self)      -> Option<&dyn FableWorldBridge>      { None }
}
```

- **5.1 `FableCharacterBridge`:** Slot-based `.modelbin` mesh/skeleton overrides (`Head`, `Torso`, `Hands`, `Legs`, `Hair`, `Weapon`), runtime `Mrph` morph target weights (build, facial sliders, age/morality), and namespaced wardrobe/material/skin registration (`mod_id:outfit_slug`).
- **5.2 `FableUiBridge`:** Self-contained DX12 ImGui overlay canvas (HDR/FrameGen-resilient), native menu/HUD virtual asset overrides, `OnMenuOpened`/`OnMenuClosed` lifecycle events, and `WndProc`/RawInput/XInput focus gating.
- **5.3 `FableEconomyBridge`:** Vendor stock injection (`OnShopInventoryPopulate`), dynamic price/reputation hooks (`OnCalculateItemPrice`), property/landlord rent & wage hooks, and job/minigame reward callbacks.
- **5.4 `FableNpcSocialBridge`:** Persistent villager memory flags, daily routines/employment states, per-settlement reputation traits & faction standings, and romance/family/companion hooks backed by co-save state where needed.
- **5.5 `FableCombatBridge`:** Melee, ranged, and Will spell damage/upgrade hooks, combo/finisher triggers, weapon attribute overrides, and encounter/spawn table tuning.
- **5.6 `FableWorldBridge`:** Quest stage flags & dialogue registration (`OnQuestStageChanged`), Demon Door unlock hooks, region streaming/fast-travel triggers, time-of-day/weather overrides, and audio virtual overrides.

---

## 6. Developer Authoring, Pre-Launch Verification & Docs Pipeline

1. **Zero-Friction Scaffolding (`fablex new`):** Generates a ready-to-run mod folder (`manifest.json`, `config.defaults.toml`, sample Tier 1/2/3 entry point, `.luarc.json`, and `MockEngineBridge` unit test).
2. **Generated IDE Autocomplete (`sdk-types/`):** CI and `fablex codegen` auto-generate `sdk-types/fablex_sdk.h` (from `fablex-abi`) and `sdk-types/fablex_api.lua` (from `fablex-script`), eliminating API/docs drift.
3. **Clear Hot-Reload Semantics:**
   - **Immediate Live Reload (<100ms):** `FableExtMods/_config/<mod_id>.toml`, `scripts/*.lua` (clean per-mod VM swap), and `FableUiBridge` ImGui layouts.
   - **Next Resource-Load / Cell-Transition Reload:** `patches/*.patch.json` (re-materialized into `_runtime/cache/`) and `assets/*` overrides (unless an engine resource-reloader hook is discovered post-launch).
4. **Pre-Launch Integration Host (`tests/dummy-dx12-host/`):** A standalone Win32/DX12 executable (running on DX12 WARP software adapter in Windows CI) that statically imports `version.dll` and exercises real proxy bootstrap (verifying zero loader-lock deadlocks), HDR + `ResizeBuffers` ImGui overlay rendering, Lua 5.4 hot-reload, and a deliberate Tier 3 SEH access violation verifying `fablex-crashwatch.exe` produces an attributed `crash_report.zip`.
5. **Docs-as-Code (`docs/` on Astro + Starlight + Cloudflare Pages):** `#![deny(missing_docs)]` is enforced in CI on `fablex-abi`, `fablex-sdk`, and `fablex-bridge-api` alongside `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`. User-facing documentation is built with **Astro 7.4 + `@astrojs/starlight` 0.43 + `starlight-links-validator` 0.27** (`output: 'static'`, zero SSR adapter) and hosted on **Cloudflare Pages** (`docs/.node-version` = `22`, `docs/wrangler.toml` `pages_build_output_dir = "dist"`, `docs/public/_headers`, `docs/scripts/sync-static.mjs`), serving Getting Started (including MO2/Nexus and Steam Deck/Proton `WINEDLLOVERRIDES`), Cookbook Recipes, Architecture, and the complete `FX-E*` Error Code Catalog, CLI, JSON Schemas, C ABI/LuaLS APIs, and RPG Domain references.

---

## 7. Error Handling, Sandboxing & Diagnostic Architecture

### 7.1 Tiered Fault Isolation & Attribution
- **Tier 2 Scripts (In-Process Quarantine — Game Stays Alive):** Lua 5.4 runtime errors, memory-limit violations, or instruction-quota timeouts (`FX-E401` / `FX-E402`) are caught per-mod with exact file/line tracebacks, quarantining *only* the offending mod's failing callback while all other mods and Fable continue uninterrupted.
- **Tier 3 Native Plugins (C SEH Attribution + Fail-Fast):** All native FFI calls execute through a small C `__try`/`__except` shim (compiled via `cc`) that records the active `mod_id` and callback site in a thread-local fault slot.
  - Logical error returns (`FablexStatus::Err*`) are handled gracefully and logged without crashing (`FX-E406`).
  - Hardware exceptions (`STATUS_ACCESS_VIOLATION`, etc.) are **never silently swallowed to continue execution** (avoiding heap/lock corruption); the SEH shim logs exact `mod_id` attribution (`FX-E405`), signals `fablex-crashwatch.exe` (only once the watcher has completed its handshake), waits for the bundle, then chains to the previously installed unhandled-exception filter (the game's own crash reporter, then Windows Error Reporting) instead of terminating the process itself. The filter path is allocation-free and lock-free, and an attribution is cleared as soon as its guarded call returns or is unwound by an outer handler, so a fault the game recovered from is never blamed for a later crash.

### 7.2 Structured Error Code Catalog (`FX-E*`)
Every diagnostic emits **What failed**, **Mod(s) involved**, **Why**, and **How to fix**:
- `FX-E1xx` (**Manifest, Schema & Load Order**): `FX-E101` (invalid manifest/mod_id), `FX-E102` (missing/incompatible dependency), `FX-E103` (`game_build_range` mismatch), `FX-E104` (dependency cycle), `FX-E108` (unsupported `abi_version`), `FX-E109` (unavailable `required_domains`), `FX-E112` (invalid `load_order.schema.json`).
- `FX-E2xx` (**VFS & Patch Conflicts**): `FX-E201` (patch schema or positional `[N]` selector error), `FX-E202` (typed coercion failure), `FX-E203` (invalid ForzaTech asset header), `FX-E205` (info: LWW scalar `set`+`set` override), `FX-E209` (exclusive virtual path/patch collision), `FX-E210` (later whole-file override discards earlier `.bxml` patches), `FX-E214` (selector matched zero nodes), `FX-E215` (unexpected multi-match without `allow_multi_match`), `FX-E216` (patch targets subtree removed by earlier mod).
- `FX-E3xx` (**Engine Bridge & Signatures**): `FX-E302` (signature unresolved on current Steam build; domain degraded), `FX-E310` (DX12 overlay disabled via safe-mode fallback), `FX-E312` (DX12 device removed/reset).
- `FX-E4xx` (**Runtime Sandbox Faults & Rollback**): `FX-E401` (Lua callback quarantined after runtime/syntax error), `FX-E402` (Lua mod exceeded memory or instruction quota), `FX-E405` (native plugin SEH hardware fault attributed at FFI boundary), `FX-E406` (native plugin logical `FablexStatus` error), `FX-E407` (transactional boot rollback executed).

### 7.3 Out-of-Process Crash Bundles & Rollback
- **Transactional Boot Rollback:** If any mod fails preflight or `on_world_pre_init`, `fablex-scene` replays its rollback log (`FX-E407`) to cleanly clear VFS registrations, detach multiplexer callbacks, and drop the failing Lua VM without tainting healthy mods.
- **Out-of-Process Crash Watcher (`fablex-crashwatch.exe`):** Instead of allocating memory or compressing `.zip` files inside an in-process VEH handler (which risks first-chance noise and corrupted-heap deadlocks), `fablex-stage` registers `SetUnhandledExceptionFilter` + shares a pre-allocated lock-free ring buffer with `fablex-crashwatch.exe`. On any fatal exception, the watcher writes a minidump + `FableExtMods/_runtime/crash_reports/crash_report_<timestamp>.zip` containing:
  1. Active `fablex_load_order.json`, resolved mod graph, and `FableRpgBridge` domain availability matrix.
  2. Exact Steam build ID, DX12/Streamline environment snapshot, and attributed `mod_id` FFI/Lua stack.
  3. Last 250 structured JSON log events—ready for drag-and-drop upload to Nexus Mods bug reports.

---

## 8. AI-Accelerated Phased Implementation Plan

> **Velocity Premise:** With AI-assisted implementation, the entire engine-agnostic core, schemas, Lua 5.4 host, proxy/DX12/SEH harness, MO2 plugins, and Phase 0 `forzatech-formats` suite can be built and verified in **weeks rather than months**—completing well ahead of the Feb 18, 2027 Early Access date so pre-launch time goes into hardening and automated Day-1 recon tooling. Only live binary inspection and memory-struct discovery are physically gated by Feb 18.

### Phase 0: Complete Core Stack, `forzatech-formats`, Proxy, DX12 Harness, MO2 Suite & Astro Docs (Dec 9–23, 2026)
- [x] Initialize `C:\dev\fable-ext` Cargo workspace with strict OS/engine DAG separation (`fablex-abi`, `forzatech-formats`, `fablex-sdk`, `fablex-bridge-api`, `fablex-scene`, `fablex-script`, `fablex-proxy`, `forzatech-bridge`, `fablex-stage`, `fablex-cli`) and `#![deny(missing_docs)]` on public SDK crates.
- [x] Lock `schemas/manifest.schema.json`, `schemas/patch.schema.json` (keyed selectors + composable algebra), and `schemas/load_order.schema.json`.
- [x] Implement `forzatech-formats` Phase 0 suite (pure zero-`unsafe` byte-slice parsers/writers for `.modelbin`, `.swatchbin`/`.pb`, `.materialbin`/`.shaderbin`, `.bxml`, `.str`, `.zip`/`.minizip`, plus SQLite/`.slt` schema inspection & TFIT encryption detection).
- [x] Implement `fablex-abi` (`#[repr(C)]` + `query_domain` + `cbindgen` header), `fablex-sdk` (Rust wrappers + co-save API), `fablex-bridge-api` (`MockEngineBridge`), and `fablex-scene` (solver, patch merger + provenance tracer, static callback registry, rollback log).
- [x] Implement `fablex-script` (per-mod Lua 5.4 `mlua` VMs, RAM/instruction quotas, event bus, hot-reload, `fablex_api.lua` generator) and `fablex-cli` (`new`, `check --json`, `inspect --trace`, `pack --fomod`, `codegen`).
- [x] Implement `fablex-proxy` (`version.dll` + `winhttp.dll` fallback, deferred post-loader-lock bootstrap), `fablex-stage` (C SEH attribution shim + `fablex-crashwatch.exe` + polling hot-reloader), and `forzatech-bridge` DX12 ImGui overlay (HDR/resize/Direct-queue filtering + input gating).
- [x] Build and pass CI on `tests/dummy-dx12-host/` (WARP DX12 + proxy load + HDR resize + Lua hot-reload + deliberate SEH crash bundle).
- [x] Implement `mo2-plugin/` (`game_fable.py`, `fablex_mo2_sync.py`, `fablex_diagnose.py`), static **Astro 7.4 + Starlight 0.43** docs in `docs/` configured for **Cloudflare Pages**, and dual-OS GitHub Actions CI/CD (`.github/workflows/ci.yml` and `.github/workflows/docs.yml`).

### Phase 1: Live Fixture Validation, Recon Mode & Pre-Launch Hardening (Dec 24, 2026 – Feb 17, 2027)
- [x] *(Late Dec – Early Jan)* Validate `forzatech-formats` against expanded community ForzaTech sample fixtures and wire live patch previews into `fablex inspect` (`--entry`, `--diff`, `--write-preview`, `--game-build`).
- [x] *(Early Jan)* Stress-test `forzatech-bridge` **Recon Mode** (automated dump of module imports, `CreateFileW` / `IDStorageFactory::OpenFile` traces, DX12 swapchain/Streamline state, `recon_report.json` Day-1 triage, and `fablex recon` live/offline PE64 CLI analyzer).
- [x] *(Mid Jan)* Build and automate CLI validation + FOMOD packaging tests for the 3 reference starter mods across all three authoring tiers (`examples/bxml-economy-rebalance`, `examples/lua-npc-inspector`, `examples/hero-morph-unlocker`), and publish the Astro Starlight **Day-1 Recon Triage Playbook** (`docs/src/content/docs/architecture/day1-recon-playbook.md`) for Cloudflare Pages docs.
- [ ] *(Late Jan – Feb 17)* Stress-test MO2 USVFS + Steam AppID launch + Steam Deck/Proton `WINEDLLOVERRIDES` + ReShade/FrameGen coexistence on live test DX12 titles end-to-end.

### Phase 2: Launch-Week Rapid Triage & Core Bring-Up (Feb 18–23, 2027)
- [ ] **Day 1 (Feb 18 Early Access — Recon & Decision Tree):** Run Recon Mode on Steam build; confirm `version.dll` (or instant swap to `winhttp.dll`); assess archive encryption/DirectStorage usage and pick VFS hook path (*internal ForzaTech mount layer* vs. *post-decryption in-memory loader* vs. *OS fallback*).
- [ ] **Days 2–3 (Feb 19–20 — Tier 1 & Tier 2 Live):** Land `ForzaTechBridge` VFS overrides + `.bxml`/`.slt` patching, confirm DX12 ImGui overlay + input gating live in-game, and validate MO2 `fablex_mo2_sync.py` + `fablex_diagnose.py` end-to-end.
- [ ] **Days 4–6 (Feb 21–23 Public Launch — First RPG Domains & Starter Mods):** Run AI-assisted signature/struct discovery for initial **`character`** (morphs/slots) and **`economy`** (vendors/pricing) adapters, and ship verified releases of the three starter mods (`bxml-economy-rebalance`, `lua-npc-inspector`, `hero-morph-unlocker`) packaged for MO2 + Nexus Mods.

### Phase 3: Post-Launch RPG Domain Expansion & Stabilization (Feb 24, 2027+)
- [ ] Bring online remaining RPG domains (`npc_social`, `combat`, `world`) and game-save co-save hooks incrementally, promoting verified domain vtables from `0.x-experimental` → `v1`.
- [ ] Automate post-patch Steam signature verification checks, expand cookbook recipes for real Fable assets, and refine community tooling.

---

## 9. Resolved Architectural Decisions (Review Sign-Off)

| Topic | Decision Adopted | Rationale |
| :--- | :--- | :--- |
| **USVFS vs. Runtime VFS / DirectStorage** | Hook ForzaTech's internal logical asset mount layer first; any OS fallback hooks strictly *above* USVFS (`CreateFileW` / `IDStorageFactory::OpenFile`) with `TL_IN_HOOK`, pre-materialized `_runtime/cache/`, and `PollWatcher` hot-reload. | Prevents `NtCreateFile` trampoline collisions and USVFS re-entrancy deadlocks; handles DirectStorage IoRing archive byte-range reads and USVFS `ReadDirectoryChangesW` blind spots. |
| **Tier 2 Scripting Runtime** | Single runtime: **Lua 5.4 via `mlua`** (`vendored`, per-mod isolated VM, memory & instruction quotas). | Maximizes Nexus Mods adoption and LuaLS IDE support while guaranteeing deterministic sandboxing, clean Windows MSVC builds, and leak-free hot-reload. |
| **`.bxml` Patch Schema** | Constrained attribute-keyed paths (`expect_matches: 1`), typed binary coercion, composable arithmetic/list ops (`add`/`multiply`/`append`/`upsert`/`when`), LWW soft-override for `set`+`set`, and full provenance tracing. | Survives game patches without positional index breakage and lets multiple economy/balance mods coexist cleanly without manual patching. |
| **Steam Proxy & DX12 Overlay** | Thin `version.dll` shim (`winhttp.dll` fallback, never `dxgi.dll`/`dinput8.dll`) with deferred post-loader-lock bootstrap; self-contained DX12 ImGui (`Present`/`Present1`/`ResizeBuffers`, `DIRECT` queue filter, dynamic HDR PSO, Streamline awareness, safe-mode toggle, RawInput/XInput gating). | Eliminates `DllMain` deadlocks, avoids ReShade/Special K/FrameGen collisions, and handles modern HDR/Alt-Tab/FrameGen edge cases cleanly. |
| **FFI Safety & Crash Isolation** | Split `fablex-abi` (`#[repr(C)]` + COM-style `query_domain`) from `fablex-sdk` and `fablex-script`; static `ArcSwap` hook multiplexers; C `__try`/`__except` SEH attribution + fail-fast + out-of-process `fablex-crashwatch.exe`. | Avoids UB from Rust `&dyn` across FFI, eliminates runtime hook-unpatch races, and guarantees reliable crash bundles even under heap corruption. |
| **MO2 `dataDirectory` & Co-Saves** | Scope MO2 `dataDirectory` strictly to `<SteamGameRoot>\FableExtMods\` (with `ModDataChecker` unwrapping both `<mod_id>/` and `FableExtMods/<mod_id>/`); store `<save_slot>.fablex` co-saves directly adjacent to Fable's native saves. | Prevents mod archives from overwriting root game binaries, keeps Nexus packaging clean, and lets MO2's per-profile save isolation manage co-saves automatically alongside vanilla saves. |
| **Documentation Platform** | Static **Astro 7.4 + `@astrojs/starlight` 0.43 + `starlight-links-validator` 0.27** (`output: 'static'`, zero SSR adapter) deployed to **Cloudflare Pages**. | Delivers fast static search (Pagefind), MDX components, build-time link validation, synced JSON Schema downloads, and zero-cost Cloudflare Pages hosting on Node 22. |
