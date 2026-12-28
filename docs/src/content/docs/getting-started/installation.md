---
title: Installation (full reference)
description: How to install FableExt into Fable (Steam) on Windows x64, including safe proxy selection and recon mode.
---

Most players want the short [Install FableExt](/getting-started/install-for-players/) guide instead. It covers [Fable Mod Manager](/mod-manager/) (recommended, early test build), Mod Organizer 2, Vortex and installing by hand. This page is the full reference.

FableExt sits next to the **Steam** release of *Fable*. It doesn't change the game's archives or its EXE.

## Pre-built release archives

Download the archives for your platform from the [GitHub Releases](https://github.com/fallenclocks/fable-ext/releases) page:

| Archive | What is in it and where it goes |
| :--- | :--- |
| `fable-ext-<tag>-win64-runtime.zip` | What players need (**DLLs, config and data, with no `.exe` or `.cmd` files**): the proxy (`version.dll`), `FableExtMods/_bin/` (`fablex_core.dll`, which also writes crash reports, and the ID table `fablex-ids.bundled.json`), `FableExtMods/_config/fablex.example.toml` (never `fablex.toml`, so updating keeps your settings; FableExt creates `fablex.toml` on first launch), `FableExtMods/SHA256SUMS.txt`, `fallback-winhttp/winhttp.dll`, and `INSTALL.txt`. Check [proxy selection](#proxy-dll-selection-versiondll-vs-winhttpdll) before extracting into `<SteamGameRoot>/`. |
| `fable-ext-<tag>-win64-diagnostics.zip` | Optional diagnostics & crash watcher add-on (goes into `FableExtMods/` and shares no files with the runtime): `FableExtMods/_bin/fablex-crashwatch.exe` (adds a `crash.dmp` to crash reports), the smaller player `FableExtMods/_bin/fablex.exe` CLI (`check`, `conflicts`, `doctor`, `explain`, `bisect`, `save`, `lock`, `install`, `uninstall`, `update`, `mods`), `Run-FableExt-Doctor.cmd`, `Start-FableExt-SafeMode.cmd`, `Create-Support-Bundle.cmd`, `DIAGNOSTICS.txt`, and `SHA256SUMS-diagnostics.txt`. |
| `fable-ext-<tag>-win64-sdk-cli.zip` | For mod authors on Windows: the full `fablex.exe` (all commands: `new`, `run`, `dev`, `pack`, `bisect`, `lock`, `save`, etc.), `fablex-mock.exe` (the mock game `fablex run` starts), `sdk-types/` (`fablex_sdk.h`, the C++ wrapper `fablex.hpp`, `fablex_api.lua`, `fablex_api.json`, and the ID catalogues `fablex_ids.lua`, `.h`, `.rs`), `schemas/`, examples, optional `Add-To-Path.ps1`, and a local Rust workspace with `fablex-sdk`, `fablex-abi` and `fablex-bridge-api`. Extract the whole archive and follow the `README.md` in its root. Point `fablex new demo --lang rust --sdk-path <folder>` at the extracted folder. Cargo may download dependencies on first use. |
| `fable-ext-<tag>-mo2-plugin.zip` | The Mod Organizer 2 plugin, a `fablex/` folder (`game_fable.py`, `fablex_mo2_sync.py`, `fablex_diagnose.py`). Extract into your MO2 `plugins/` directory. |
| `fable-ext-<tag>-win64-symbols.zip` | Debug symbols (`.pdb`) for every shipped DLL and EXE. Players never need it. Maintainers use it to read the function names in a `crash.dmp`. |
| `fablex_mesh_tools-<version>.zip` | The [Blender add-on](/reference/blender-addon/) for mesh authors, a separate download (GPL-3.0-or-later, versioned with Blender rather than the runtime). Players never need it. Install it from Blender, not into the game. |
| `fable-ext-<tag>-linux-x64-cli.tar.gz` | For mod authors on Linux x64: the full `fablex`, `fablex-mock` (the mock game for `fablex run`), `sdk-types/`, `schemas/`, `examples/`, a local Rust SDK workspace (`fablex-abi`, `fablex-sdk`, `fablex-bridge-api`), and `README.md`. |

### Verifying checksums (`SHA256SUMS.txt`)

FableExt binaries are not code-signed. Every release publishes a `SHA256SUMS.txt` next to the archives, and each archive carries hashes for the DLLs and EXEs inside it (`FableExtMods/SHA256SUMS.txt` for the runtime and `FableExtMods/SHA256SUMS-diagnostics.txt` for the optional diagnostics add-on). See [Verifying downloads](/getting-started/verifying-downloads/) for how to check them and what to do if Windows Defender holds a new DLL.

## Game directory layout

Once installed, your Steam game folder looks like this:

```text
<SteamGameRoot>/
├── FableExtMods/                         # All mods and FableExt's own files (MO2: dataDirectory, USVFS root)
│   ├── <mod_id>/                         # Individual mod folders (manifest.json, assets/, patches/, scripts/, plugins/)
│   ├── _bin/
│   │   ├── fablex_core.dll               # fablex-stage orchestrator (includes built-in in-process crash reporting)
│   │   ├── fablex-ids.bundled.json       # Bundled ID table (overridden by a newer fablex-ids.json)
│   │   ├── fablex-crashwatch.exe         # Optional (from win64-diagnostics.zip): out-of-process crash.dmp watcher
│   │   └── fablex.exe                    # Optional (from win64-diagnostics.zip): slim player CLI
│   ├── SHA256SUMS.txt                    # Hashes of every DLL in the runtime zip
│   ├── Run-FableExt-Doctor.cmd           # Optional (from win64-diagnostics.zip): double-click health check
│   ├── Start-FableExt-SafeMode.cmd       # Optional (from win64-diagnostics.zip): one-shot mod-free start
│   ├── Create-Support-Bundle.cmd         # Optional (from win64-diagnostics.zip): privacy-safe support ZIP
│   ├── SHA256SUMS-diagnostics.txt        # Optional (from win64-diagnostics.zip): hashes of diagnostics EXEs
│   ├── _config/
│   │   ├── fablex.toml                   # Runtime settings, created on first launch if missing
│   │   ├── fablex.example.toml           # Fresh defaults for reference (updates replace this one)
│   │   └── <mod_id>.toml                 # Mutable user overrides (routes cleanly into MO2 Overwrite/)
│   ├── _saves/                           # Mod data of each game save. Keep it with your saves
│   ├── _runtime/
│   │   ├── cache/                        # Patched documents built at boot (unused ones age out)
│   │   ├── logs/                         # fablex.jsonl (+ fablex.prev.jsonl), proxy_boot.txt, last_boot.json, recon files
│   │   └── crash_reports/                # Self-contained crash_report_<timestamp>.zip bundles
│   └── fablex_load_order.json            # Generated by Fable Mod Manager, the MO2 plugin or CLI
└── version.dll                           # Thin proxy shim (or winhttp.dll fallback)
```

## Proxy DLL selection (`version.dll` vs `winhttp.dll`)

Before you extract the runtime, check the game folder for `version.dll` and `winhttp.dll`. Never overwrite an existing proxy, and leave unfamiliar or modified files in place. For MO2 setup and updates, follow the [player guide](/getting-started/install-for-players/).

FableExt loads through a small proxy DLL (`fablex-proxy-sledgehammer`). It waits until Windows has finished loading the game's DLLs before it starts the rest of FableExt.

1. **`version.dll` (the default):** put it into `<SteamGameRoot>/`. It passes all 17 Version API functions on to the real DLL in `%SystemRoot%\System32\version.dll`. We chose this name because Steam Overlay, ReShade, Special K and DLSS/FSR Frame Generation (`sl.interposer.dll`) don't use it.
2. **`winhttp.dll` (the fallback):** to switch, close the game and check that `version.dll` matches your installed FableExt release. Move it to a backup folder, check that `winhttp.dll` is absent, then copy `fallback-winhttp/winhttp.dll` from the runtime zip into the game folder. It passes every WinHTTP function on to the system DLL. Never replace `dxgi.dll` or `dinput8.dll`.
3. **Chaining (optional):** if another mod's proxy supports chaining and you trust it, put it next to the game as `version_chain.dll` (or `winhttp_chain.dll`), and FableExt's proxy will load it too.

## Steam Deck & Proton (untested)

We don't test or support Steam Deck and Linux, but these settings may work. Under Proton, Wine uses its own built-in DLLs instead of the ones in the game folder unless you tell it otherwise. Add the following to **Steam → Fable → Properties → Launch Options**:

```text
WINEDLLOVERRIDES="version=n,b" %command%
```

If you are using the `winhttp.dll` fallback proxy instead of `version.dll`, use:

```text
WINEDLLOVERRIDES="winhttp=n,b" %command%
```

## Safe-mode & recon flags

- **In-game overlay (on by default):** the F10 menu, the console and FableExt's warnings are drawn over the game. If the game crashes or draws incorrectly with it, set `overlay_enabled = false` under `[ui]` in `FableExtMods/_config/fablex.toml`. Doing that, or launching in overlay safe mode, logs `FX-E310`. Patches, Lua scripts and native plugins keep working without the overlay. FableExt also leaves the overlay off for one start by itself if the last three starts of the game did not finish.
- **Save warnings without the overlay:** if FableExt could not show a warning about mod save data in the game, a Windows message shows it at the next start.
- **Recon mode:** set `[fablex] recon = true` in `FableExtMods/_config/fablex.toml` to log how the game works for people who maintain FableExt: loaded modules, static imports, `CreateFileW` / `IDStorageFactory::OpenFile` paths, file calls that FableExt does not redirect, DX12 swapchain formats, NVIDIA Streamline detection and signature results. The log is `FableExtMods/_runtime/logs/recon.log`, and `recon_report.json` has a summary, written when the game exits.

## Next steps

- Something not working? [Run the doctor](/getting-started/troubleshooting/): double-click `FableExtMods/Run-FableExt-Doctor.cmd`. Or drop the log on [Read a log](/getting-started/read-a-log/).
- [Make your first mod with `fablex new`](/getting-started/scaffolding/)
- [Configure Mod Organizer 2 & Nexus packaging](/getting-started/mo2-and-nexus/)
