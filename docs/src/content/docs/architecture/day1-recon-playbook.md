---
title: Day-1 recon triage playbook
description: How to read the recon results on launch day, choose the proxy and file hooks from them, and try one example mod per tier.
---

This page explains how to read the recon results. For the order of the day, follow the [Release-day runbook](/architecture/release-day-runbook/).

*Fable* launches on Steam in Early Access on **Feb 18, 2027** and for everyone on **Feb 23, 2027**. **Recon mode** shows within a few minutes whether the proxy loads, which file hooks the game needs, whether the overlay gets along with the game's DX12 setup, and whether the asset tools can read its `.bxml` and `.slt` files.

## Step 0: scan the EXE before starting the game

Run `fablex recon` on the downloaded `Fable.exe`. It reads the import table from the file on disk and does not run any game code:

```bash
fablex recon /path/to/Fable.exe --json
```

Look at the `pe_imports` and `triage` fields:

- **Proxy:** whether the EXE imports `version.dll` or `winhttp.dll`.
- **DirectStorage:** whether it imports `dstorage.dll` / `dstoragecore.dll`.
- **Streamline and Steamworks:** whether it imports `sl.interposer.dll` and `steam_api64.dll`.

## Step 1: Enable Recon Mode & Launch (Windows + Steam Deck / Proton)

Turn recon mode on in the config file. The environment variable also works, but only if it reaches the game. Steam often relaunches the game and drops it, so prefer the file.

1. **Config file (`FableExtMods/_config/fablex.toml`):**

   ```toml
   [fablex]
   recon = true
   ```

2. **Environment variable:**

   ```text
   FABLEX_RECON=1
   ```

On **Steam Deck / SteamOS / Proton**, Wine ignores local proxy DLLs unless you override that in **Steam → Fable → Properties → Launch Options** (see [Installation (full reference)](/getting-started/installation/)):

```text
WINEDLLOVERRIDES="version=n,b" %command%
```

*(If Step 2 recommends switching to `winhttp.dll`, update Launch Options to `WINEDLLOVERRIDES="winhttp=n,b" %command%`.)*

Start the game, go to the main menu and wait 5 to 10 seconds so it can stream its first archives and draw some frames. Then quit normally, so that `forzatech-bridge` writes `FableExtMods/_runtime/logs/recon_report.json` (and `recon.log`).

## Step 2: read `recon_report.json` and follow the decision trees

Point [`fablex recon`](/reference/cli/#fablex-recon) at your `FableExtMods` folder. It reads `FableExtMods/_runtime/logs/recon_report.json` and prints what it recommends:

```bash
fablex recon ./FableExtMods
# Or emit machine-readable JSON for bug reports:
fablex recon ./FableExtMods --json
```

### Decision tree A: which proxy DLL

```text
Does Fable.exe import version.dll (directly or delay-loaded) and boot fablex_core.dll cleanly?
  ├── YES ──▶ Keep primary `version.dll` proxy.
  └── NO  ──▶ Does Fable.exe import `winhttp.dll`?
                ├── YES ──▶ Use `fallback-winhttp/winhttp.dll` from the runtime zip instead of `version.dll`.
                └── NO  ──▶ Inspect `recon_report.json` `modules` for transitive `version.dll` / `winhttp.dll`
                            loaders, and verify `FableExtMods/_bin/fablex_core.dll` path resolution.
```

- **Did the proxy run at all?** `FableExtMods/_runtime/logs/proxy_boot.txt` says which DLL path `version.dll` tried, the Windows error if `fablex_core.dll` would not load, and whether `fablex_bootstrap` ran. `last_boot.json` says how far FableExt got. `fablex doctor` reads both and explains the error codes. If there is no `proxy_boot.txt`, the game did not load the proxy, so go to the `winhttp.dll` branch.
- **Other mods' DLLs:** Never replace `dxgi.dll` or `dinput8.dll`. If another mod or wrapper ships its own `version.dll` (or `winhttp.dll`), leave it alone unless you know where it came from and its author supports chaining. In that case, back it up, check that the new name is free, and rename it to `version_chain.dll` (or `winhttp_chain.dll`) next to `Fable.exe`. Our proxy then loads it automatically.
- **Steam restart guard:** If `steam_api_detected = true` and `Fable.exe` relaunches outside Mod Organizer 2's USVFS, verify `steam_appid.txt` and the [one-time proxy installation](/getting-started/install-for-players/) (see [Publish on Nexus](/getting-started/mo2-and-nexus/)).

### Decision Tree B: VFS Hook Strategy (`recommended_vfs_strategy`)

Look at `directstorage_detected`, `encrypted_archives_detected`, `vfs_events` and `directstorage_events`:

```text
Does Recon observe TFIT / ZIP method 22 encrypted archives (`encrypted_archives_detected = true`)?
  ├── YES ──▶ Use `post_decryption_loader`
  │           (Raw OS file hooks see ciphertext; hook ForzaTech's post-decryption in-memory loader
  │            and serve pre-merged `OverrideSource::InMemory` buffers.)
  └── NO  ──▶ Are DirectStorage (`dstorage.dll` / `IDStorageFactory::OpenFile`) or `.zip`/`.minizip`
              streams active (`directstorage_detected = true`)?
                ├── YES ──▶ Use `internal_forzatech_mount`
                │           (IoRing reads bypass `CreateFileW`; hook ForzaTech's logical `Media\...`
                │            mount layer or `IDStorageFactory::OpenFile` above USVFS.)
                └── NO  ──▶ Use `os_create_file_w_fallback`
                            (Loose `CreateFileW` redirection strictly above USVFS with `TL_IN_HOOK`.)
```

**Does the game use file calls that FableExt does not redirect?** FableExt sends `CreateFileW` and `IDStorageFactory::OpenFile` to a mod's file. In recon mode it also counts the calls to `CreateFile2`, `GetFileAttributesExW`, `GetFileAttributesW` and `FindFirstFileExW`, and passes them on unchanged. `unwatched_file_calls` in the report has one entry for each function:

| Field | Meaning |
| :-- | :-- |
| `calls` | All calls, except those for files in `FableExtMods`. Windows, the overlay and other programs in the game's process count too |
| `in_game_folder` | Calls for a path in the game folder, where a mod can replace files |
| `replaced_by_mod` | Calls for a file that a loaded mod replaces. The game saw its own file instead |
| `first_paths` | The first 32 different paths in the game folder, each with whether a loaded mod replaces it |

- **All `in_game_folder` counts are zero:** nothing to do.
- **`CreateFile2` with game assets in `first_paths`:** the game opens these files past FableExt, so a mod's file does not load. Add a redirect for `CreateFile2`.
- **One of the others with game assets:** the game measures its own file, or looks for it, before it opens the mod's. A larger file from a mod may be cut short, and a file that only a mod has is not found. Add a redirect for that function.
- **A function has no entry:** it could not be hooked. `recon.log` says why.

On Steam Deck and Proton, `CreateFile2` goes through `CreateFileW`, so a mod's file loads there although the call is counted. Without recon mode, FableExt does not touch these four functions.

[USVFS & DirectStorage layering](/architecture/vfs-and-directstorage/) explains how these hooks work with Mod Organizer 2 and DirectStorage.

## Step 3: check the overlay, real game files and the example mods

### 1. Check Streamline, HDR10 / scRGB, and safe mode (`FX-E310`)

Look at `streamline_detected`, `dxgi_events` and `triage.overlay_warnings` in `recon_report.json`:

- **NVIDIA Streamline (`sl.interposer.dll`):** Check that `CreateSwapChainForHwnd` captures the wrapped swapchain early, with no flicker and with DLSS/FSR frame generation still working.
- **HDR10 (`R10G10B10A2_UNORM`) / scRGB (`R16G16B16A16_FLOAT`):** Toggle HDR and resize/Alt-Tab once in-game to verify backbuffer RTV release before `ResizeBuffers` / `ResizeBuffers1`.
- **Overlay is on by default.** Check on day 1 that the recon log shows `overlay queue bound` (the swapchain's creation queue) and `swapchain vtable hooked from game swapchain`, on AMD too, and with frame generation on and off. If anything conflicts, turn the overlay off (`FX-E310`). All mods keep working:

  ```toml
  [ui]
  overlay_enabled = false
  ```

- **Late boot.** If FableExt starts after the game has created its swapchain (fallback thread or the 5 s safety net), the recon log says `late boot: no swapchain creation observed; Present hooked from a probe swapchain`. Our work in `Present` still runs, but the overlay stays off for that swapchain because its creation queue is unknown. If you see this on the real game, write down which boot path was used (`FABLEX_PROXY_BOOT`).

If you get an error or a crash report (`_runtime/crash_reports/crash_report_<timestamp>.zip`), see [Error code catalog](/reference/error-codes/) and [Fault isolation & SEH crash bundles](/architecture/fault-isolation-and-seh/).

### 2. Inspect real `.bxml` and `.slt` files

Use `fablex inspect` on files from your Fable install:

```bash
# Check archive compression methods (Store / Deflate / Forza LZX 21 / encrypted 22)
fablex inspect /path/to/Fable/Media/Packages/Data.zip

# Inspect an archived .slt SQLite database or detect TFIT encryption
fablex inspect /path/to/Fable/Media/Packages/Data.zip --entry Media/Data/GameDb.slt

# Preview Tier 1 patches against an archived .bxml with semantic before->after diff
fablex inspect /path/to/Fable/Media/Packages/Data.zip \
  --entry Media/Data/Economy.bxml \
  --trace \
  --patches ./examples \
  --diff \
  --write-preview ./previews/Economy.patched.bxml
```

### 3. Try one example mod per tier (`examples/`)

Check, diff and package one example mod for each tier (Tier 1 data patches, Tier 2 Lua, Tier 3 native). The [example gallery](/examples/gallery/) lists every example, and `python3 scripts/onboarding/check_examples.py` builds them all and runs them in the mock game.

```bash
# 1. Validate manifests, patch schemas, Lua 5.4 syntax, and ForzaTech binary headers
fablex check examples --json

# 2. Trace and diff the Tier 1 Economy.bxml starter mod
fablex inspect examples/bxml-economy-rebalance/assets/Media/Data/Economy.bxml \
  --trace \
  --patches examples \
  --diff

# 3. Package them as MO2 / Nexus FOMOD zips
fablex pack examples/bxml-economy-rebalance --fomod --out bxml-economy-rebalance.zip
fablex pack examples/lua-npc-inspector --fomod --out lua-npc-inspector.zip
# On Windows, stage the native release DLL at its declared path first (Git Bash).
cargo build --release --manifest-path examples/hero-morph-unlocker/Cargo.toml
mkdir -p examples/hero-morph-unlocker/plugins
cp examples/hero-morph-unlocker/target/release/hero_morph_unlocker.dll examples/hero-morph-unlocker/plugins/
fablex pack examples/hero-morph-unlocker --fomod --out hero-morph-unlocker.zip

# 4. Run Tier 3 native plugin unit tests against MockEngineBridge
cargo test --manifest-path examples/hero-morph-unlocker/Cargo.toml
```

### 4. Survey the game's types with the explorer

Press **F9** (or run `types` in the console) and fill in the survey in [Game Object Explorer: release-day survey](/reference/explorer/#release-day-survey): how many RTTI types there are, whether the engine has its own type registry or reflection tables, whether the game database can serve as the data explorer, and which singletons hold the player and world. The self-test case `explorer.index` reports the type count and confirms memory reads work.

## Week one: gameplay functions to find

After the lifecycle IDs (#141), the week-one gameplay recon (#147) also looks for the places below. Many unrelated mods want to observe or change each of them, so each one becomes a candidate for an address-library ID and, later, an event or value pipeline. Record classes, vtables and candidate IDs only. As always, no game code, string dumps or binaries go into the repo.

| Place | What to find | Who needs it |
| :--- | :--- | :--- |
| Damage calculation | The function that turns an attack into a final damage number, with attacker, target and damage kind | Damage multipliers, difficulty mods, god mode, combat overhauls. A [value recipe](/reference/address-library/#prices-damage-and-other-values) turns it into `fablex.pipeline("combat.damage")` |
| Lethal transition | Where an actor goes from "damaged" to "dying", before death is final | Essential NPCs, bleed-out and revive mods, kill cams |
| Equip change and its reason | The equip/unequip path, and what caused it (player, script, cutscene, death, swap) | Outfit managers, transmog, body frameworks reapplying after a change |
| Finisher start | The entry point of finishing moves and paired kills | Animation replacers, finisher toggles, photo modes |
| Per-instance item IDs | Whether each item in an inventory has its own ID, and where it lives | Item enchant and rename mods, per-item co-save data |
| Indoors flag | How the game knows the player is inside a building or dungeon | Weather and lighting mods, survival needs, camera mods |
| Actor list for radius queries | The loaded-actor list or spatial grid near the player | Area effects, NPC overhauls, "who is nearby" queries |
| Game clock and time skips | The in-game clock. FableExt works the skips out from it, so the sleep, wait and fast-travel paths are only needed to know the reason | `fablex.world.game_time_hours()` and `fablex.world.on_time_skipped` (#166) |
