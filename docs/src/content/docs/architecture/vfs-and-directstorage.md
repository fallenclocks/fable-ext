---
title: USVFS & DirectStorage layering
description: How FableExt works together with Mod Organizer 2's USVFS, Windows DirectStorage, DX12 frame generation and the Steam overlay.
---

FableExt has to work inside **Mod Organizer 2's USVFS**, next to Windows 11 **DirectStorage** and **DX12 frame generation**. That limits when the proxy may load it, which file functions it may hook and how it draws the overlay.

## 1. Loading without a deadlock

The proxy, `fablex-proxy-sledgehammer` (`version.dll` or `winhttp.dll`), does not call `LoadLibraryW` inside `DllMain(DLL_PROCESS_ATTACH)`, because that can deadlock on the loader lock. It works like this:

1. `DllMain` calls `DisableThreadLibraryCalls` and checks the host EXE name. Helper processes that can load the proxy from the game folder (crash reporters, anti-cheat bootstrappers, `rundll32.exe`, and `fablex-crashwatch.exe` itself) get a pure pass-through proxy: exports are forwarded, nothing is hooked and the runtime is never loaded. Every other host is a candidate; Stage 0 then checks `boot.allowed_exes` in `_config/fablex.toml` (`FX-W001`) and refuses a crash reporter that only its name gives away, before anything is hooked.
2. For candidate hosts, `DllMain` installs lightweight PE64 IAT hooks on the host executable (`GetSystemTimeAsFileTime`, `GetStartupInfoW/A`, `GetCommandLineW/A`, `GetFileVersionInfoSizeW/A`).
3. Once Windows releases the OS Loader Lock, the first hooked call restores the IAT, loads `FableExtMods\_bin\fablex_core.dll` and invokes `fablex_bootstrap()`, which only does Stage 0 work. If a hooked import or a forwarded export is reached while the calling thread still owns the loader lock (another DLL's `DllMain`, a TLS callback), the bootstrap is deferred to the next trigger.
4. If no IAT slot could be patched (packed EXE, imports resolved at runtime), `DllMain` starts a fallback thread that boots the runtime as soon as the loader lock is released. When hooks were installed, the same thread still starts as a safety net: it waits 5 seconds and boots only if no hooked import was reached outside the loader lock by then. CI covers this path with `FABLEX_PROXY_FORCE_FALLBACK=1`.
5. The proxy sets `FABLEX_PROXY_BOOT` (`iat`, `export-stub` or `fallback-thread`) before loading the core, so recon logs show which path fired.

The proxy is built on Sledgehammer's shared proxy crate. FableExt's own older proxy, `fablex-proxy`, has the same layout and switches; it is built for CI and the self-test bundle but does not ship. Which proxy is installed is independent of `[core] runtime`: both load the same core DLL, and the core picks the runtime.

The proxy loads `fablex_core.dll` and, if there is one, an adjacent `version_chain.dll` or `winhttp_chain.dll`. Sledgehammer's shared proxy can also load extra development DLLs listed in `sledgehammer-companions.txt` or the `SLEDGEHAMMER_COMPANION_CORES` environment variable, but those would skip FableExt's safety gate and mod checks. FableExt's proxy is built with that list switched off (`companion_cores: false`), so it ignores both. To run Sledgehammer's recorder beside FableExt, build your own proxy with `CONFIG.with_companion_cores(true)` in `crates/fablex-proxy-sledgehammer/src/lib.rs`, and don't share that build.

## 2. Hooks above MO2's USVFS and DirectStorage

MO2's USVFS hooks `ntdll.dll` (`NtCreateFile`, `NtOpenFile`, `NtQueryDirectoryFile`). If FableExt hooked `NtCreateFile` too, the two hooks would collide and could deadlock.

- **Preferred:** hook ForzaTech's **logical asset / VFS mount layer**, where `Media\...` paths are resolved before DirectStorage reads from an archive.
- **Fallback:** hook *above* USVFS (`CreateFileW` and `IDStorageFactory::OpenFile`). A thread-local flag (`TL_IN_HOOK`) stops the hook from calling itself, so rewritten `FableExtMods/...` paths still go through USVFS.
- **Only the game's own reads are redirected:** A file open is sent to a mod's file only if it reads an existing file inside the game's folder (or next to `FableExtMods`). An open that asks for write access, or that could create, replace or empty the file, keeps its own path, so what the game writes never lands in a mod's file. A file elsewhere that has the same ending, such as `Media\Data\Economy.bxml` in another program's folder, is left alone too. Recon mode logs both cases. A game that opens its assets for reading and writing at once won't get the mod's version.
- **Patches are merged before streaming starts:** all `.bxml` patches are merged during boot into `FableExtMods/_runtime/cache/objects/`, named by content hash and reused across starts (or held as `OverrideSource::InMemory`, which works with `DSTORAGE_REQUEST_SOURCE_MEMORY`). The file hooks do no reading or merging of their own.
- **Hot reload under USVFS:** `ReadDirectoryChangesW` misses edits in MO2's virtual folders. `fablex-stage` therefore polls with `notify::PollWatcher` (every 250–500 ms) and prefers the `real_path` folders exported by `fablex_mo2_sync.py`.

## 3. DX12 overlay and frame generation

`forzatech-bridge` keeps its ImGui renderer (`FableUiBridge`) apart from the game's rendering. It:

- Uses only `D3D12_COMMAND_LIST_TYPE_DIRECT` queues in `ID3D12CommandQueue::ExecuteCommandLists` and ignores `COPY` and `COMPUTE` queues.
- Has its own `ID3D12CommandAllocator`, `ID3D12GraphicsCommandList` and shader-visible SRV descriptor heap, so it can run next to the Steam overlay and ReShade.
- Releases its backbuffer RTVs before `ResizeBuffers` / `ResizeBuffers1`, and switches PSO formats between SDR (`R8G8B8A8_UNORM`), HDR10 (`R10G10B10A2_UNORM` with the PQ color space; without it that format is 10-bit SDR), and scRGB (`R16G16B16A16_FLOAT`).
- Captures swapchains early, at `CreateSwapChainForHwnd`, to stay compatible with NVIDIA Streamline (`sl.interposer.dll`) and FSR frame generation. If that fails, safe mode turns the overlay off (`FX-E310`).
