---
title: USVFS & DirectStorage Layering
description: How FableExt coexists with Mod Organizer 2 USVFS, Windows DirectStorage, DX12 Frame Generation, and Steam Overlay.
---

Running inside **Mod Organizer 2's USVFS** alongside Windows 11 **DirectStorage** and **DX12 Frame Generation** imposes strict rules on proxy bootstrap, file hooks, and swapchain overlays.

## 1. Zero-Deadlock Deferred Proxy Bootstrap

The proxy, `fablex-proxy-sledgehammer` (`version.dll` or `winhttp.dll`), never calls `LoadLibraryW` inside `DllMain(DLL_PROCESS_ATTACH)`. Instead:

1. `DllMain` calls `DisableThreadLibraryCalls` and checks the host EXE name. Helper processes that can load the proxy from the game folder (crash reporters, anti-cheat bootstrappers, `rundll32.exe`, and `fablex-crashwatch.exe` itself) get a pure pass-through proxy: exports are forwarded, nothing is hooked and the runtime is never loaded. Every other host is a candidate; Stage 0 then checks `boot.allowed_exes` in `_config/fablex.toml` (`FX-W001`) before anything is hooked.
2. For candidate hosts, `DllMain` installs lightweight PE64 IAT hooks on the host executable (`GetSystemTimeAsFileTime`, `GetStartupInfoW/A`, `GetCommandLineW/A`, `GetFileVersionInfoSizeW/A`).
3. Once Windows releases the OS Loader Lock, the first hooked call restores the IAT, loads `FableExtMods\_bin\fablex_core.dll` and invokes `fablex_bootstrap()`, which only does Stage 0 work. If a hooked import or a forwarded export is reached while the calling thread still owns the loader lock (another DLL's `DllMain`, a TLS callback), the bootstrap is deferred to the next trigger.
4. If no IAT slot could be patched (packed EXE, imports resolved at runtime), `DllMain` starts a fallback thread that boots the runtime as soon as the loader lock is released. When hooks were installed, the same thread still starts as a safety net: it waits 5 seconds and boots only if no hooked import was reached outside the loader lock by then. CI covers this path with `FABLEX_PROXY_FORCE_FALLBACK=1`.
5. The proxy sets `FABLEX_PROXY_BOOT` (`iat`, `export-stub` or `fallback-thread`) before loading the core, so recon logs show which path fired.

The proxy is built on Sledgehammer's shared proxy crate. FableExt's own older proxy, `fablex-proxy`, has the same layout and switches; it is built for CI and the self-test bundle but does not ship. Which proxy is installed is independent of `[core] runtime`: both load the same core DLL, and the core picks the runtime.

The proxy loads `fablex_core.dll` and, if there is one, an adjacent `version_chain.dll` or `winhttp_chain.dll`. Sledgehammer's shared proxy can also load extra development DLLs listed in `sledgehammer-companions.txt` or the `SLEDGEHAMMER_COMPANION_CORES` environment variable, but those would skip FableExt's safety gate and mod checks. FableExt's proxy is built with that list switched off (`companion_cores: false`), so it ignores both. To run Sledgehammer's recorder beside FableExt, build your own proxy with `CONFIG.with_companion_cores(true)` in `crates/fablex-proxy-sledgehammer/src/lib.rs`, and don't share that build.

## 2. Hook Layering Above MO2 USVFS & DirectStorage

MO2's USVFS hooks `ntdll.dll` (`NtCreateFile`, `NtOpenFile`, `NtQueryDirectoryFile`). Hooking `NtCreateFile` inside a mod framework causes trampoline collisions and mutex re-entrancy deadlocks.

- **Primary Strategy:** Hook ForzaTech's **logical asset / VFS mount layer** where `Media\...` paths resolve before DirectStorage archive offset reads.
- **OS / DirectStorage Fallback:** Hook strictly *above* USVFS (`CreateFileW` and `IDStorageFactory::OpenFile`) guarded by a thread-local re-entrancy flag (`TL_IN_HOOK`), so rewritten `FableExtMods/...` paths still traverse USVFS cleanly.
- **Only the game's own reads are redirected:** A file open is sent to a mod's file only if it reads an existing file inside the game's folder (or next to `FableExtMods`). An open that asks for write access, or that could create, replace or empty the file, keeps its own path, so what the game writes never lands in a mod's file. A file elsewhere that has the same ending, such as `Media\Data\Economy.bxml` in another program's folder, is left alone too. Recon mode logs both cases. A game that opens its assets for reading and writing at once won't get the mod's version.
- **Pre-Materialized Merge Cache:** All `.bxml` patches are merged during boot into `FableExtMods/_runtime/cache/objects/`, named by content hash and reused across starts (or held as `OverrideSource::InMemory` compatible with `DSTORAGE_REQUEST_SOURCE_MEMORY`) before asset streaming begins—zero nested I/O inside file hooks.
- **USVFS-Safe Hot-Reload:** Because `ReadDirectoryChangesW` misses edits under virtualized MO2 views, `fablex-stage` uses `notify::PollWatcher` (250–500ms) prioritizing `real_path` directories exported by `fablex_mo2_sync.py`.

## 3. DX12 Overlay & Frame Generation Resilience

`forzatech-bridge` isolates its ImGui renderer (`FableUiBridge`) from game render passes:

- Filters `ID3D12CommandQueue::ExecuteCommandLists` strictly for `D3D12_COMMAND_LIST_TYPE_DIRECT` (ignoring `COPY` and `COMPUTE` queues).
- Maintains its own `ID3D12CommandAllocator`, `ID3D12GraphicsCommandList`, and shader-visible SRV descriptor heap for clean coexistence with Steam Overlay and ReShade.
- Releases backbuffer RTVs cleanly before `ResizeBuffers` / `ResizeBuffers1` and dynamically switches PSO formats between SDR (`R8G8B8A8_UNORM`), HDR10 (`R10G10B10A2_UNORM` with the PQ color space; without it that format is 10-bit SDR), and scRGB (`R16G16B16A16_FLOAT`).
- Captures swapchains early at `CreateSwapChainForHwnd` to stay compatible with NVIDIA Streamline (`sl.interposer.dll`) and FSR Frame Generation, with safe-mode fallback `FX-E310`.
