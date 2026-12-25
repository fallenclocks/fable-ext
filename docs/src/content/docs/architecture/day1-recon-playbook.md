---
title: Day-1 Recon Triage Playbook
description: Step-by-step launch-day procedure for inspecting Fable's live Steam PE64 imports, DirectStorage/encryption posture, DX12 Streamline/HDR state, and smoke-testing one reference mod per tier.
---

This page helps to read the recon results. For the order of the day, follow the [Release-Day Runbook](/architecture/release-day-runbook/).

When *Fable* launches on Steam (Early Access **Feb 18, 2027** / Public **Feb 23, 2027**), use this repeatable **Recon Mode** guide to confirm proxy injection, VFS hook strategy, DX12 overlay compatibility, and live `.bxml`/`.slt` asset tooling within minutes.

## Step 0: Offline PE64 Import Scan (Before Booting the Game)

Before launching `Fable.exe`, run `fablex recon` directly against the downloaded Steam executable on disk. The pure-Rust PE32+ scanner inspects the static Import Address Table (`DataDirectory[1]`) without executing any game code:

```bash
fablex recon /path/to/Fable.exe --json
```

Check the emitted `pe_imports` and `triage` fields right away:

- **Proxy preview:** Checks whether `version.dll` or `winhttp.dll` is statically imported.
- **DirectStorage preview:** Flags `dstorage.dll` / `dstoragecore.dll`.
- **Streamline & Steamworks preview:** Flags `sl.interposer.dll` and `steam_api64.dll`.

## Step 1: Enable Recon Mode & Launch (Windows + Steam Deck / Proton)

Enable Recon Mode in the config file. The environment variable also works, but only if it reaches the game process: Steam often relaunches the game and drops it, so prefer the file.

1. **Config file (`FableExtMods/_config/fablex.toml`):**

   ```toml
   [fablex]
   recon = true
   ```

2. **Environment variable:**

   ```text
   FABLEX_RECON=1
   ```

On **Steam Deck / SteamOS / Proton**, Wine ignores local proxy DLLs unless overridden in **Steam → Fable → Properties → Launch Options** (see [Installation (full reference)](/getting-started/installation/)):

```text
WINEDLLOVERRIDES="version=n,b" %command%
```

*(If Step 2 recommends switching to `winhttp.dll`, update Launch Options to `WINEDLLOVERRIDES="winhttp=n,b" %command%`.)*

Boot the game to the main menu, wait 5–10 seconds for initial archive streaming and swapchain presentation, then exit cleanly so `forzatech-bridge` flushes `FableExtMods/_runtime/logs/recon_report.json` (and `recon.log`).

## Step 2: Analyze `recon_report.json` & Follow the Decision Trees

Point [`fablex recon`](/reference/cli/#fablex-recon) at your staging directory to parse `FableExtMods/_runtime/logs/recon_report.json` and print the automated Day-1 triage decision:

```bash
fablex recon ./FableExtMods
# Or emit machine-readable JSON for bug reports:
fablex recon ./FableExtMods --json
```

### Decision Tree A: Win32 Proxy Selection

```text
Does Fable.exe import version.dll (directly or delay-loaded) and boot fablex_core.dll cleanly?
  ├── YES ──▶ Keep primary `version.dll` proxy.
  └── NO  ──▶ Does Fable.exe import `winhttp.dll`?
                ├── YES ──▶ Use `fallback-winhttp/winhttp.dll` from the runtime zip instead of `version.dll`.
                └── NO  ──▶ Inspect `recon_report.json` `modules` for transitive `version.dll` / `winhttp.dll`
                            loaders, and verify `FableExtMods/_bin/fablex_core.dll` path resolution.
```

- **Did the proxy run at all?** `FableExtMods/_runtime/logs/proxy_boot.txt` says which DLL path `version.dll` tried, the Windows error if `fablex_core.dll` would not load, and whether `fablex_bootstrap` ran; `last_boot.json` says how far the core got. `fablex doctor` reads both and explains the error codes. If the proxy never wrote `proxy_boot.txt`, the game did not load it: go to the `winhttp.dll` branch.
- **Third-party DLL coexistence:** Never replace `dxgi.dll` or `dinput8.dll`. If another mod or wrapper ships its own `version.dll` (or `winhttp.dll`), leave it alone unless you verify its origin and its author supports chaining. Back it up and check the destination is empty before renaming it to `version_chain.dll` (or `winhttp_chain.dll`) next to `Fable.exe` so the proxy chains to it automatically.
- **Steam restart guard:** If `steam_api_detected = true` and `Fable.exe` relaunches outside Mod Organizer 2's USVFS, verify `steam_appid.txt` and the [one-time proxy installation](/getting-started/install-for-players/) (see [MO2 & Nexus Packaging](/getting-started/mo2-and-nexus/)).

### Decision Tree B: VFS Hook Strategy (`recommended_vfs_strategy`)

Inspect `directstorage_detected`, `encrypted_archives_detected`, `vfs_events`, and `directstorage_events`:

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

For full USVFS / DirectStorage layering invariants, see [USVFS & DirectStorage Layering](/architecture/vfs-and-directstorage/).

## Step 3: Verify DX12 Overlay, Live Assets & Starter Mods

### 1. Check Streamline, HDR10 / scRGB, and Safe-Mode (`FX-E310`)

Inspect `streamline_detected`, `dxgi_events`, and `triage.overlay_warnings` in `recon_report.json`:

- **NVIDIA Streamline (`sl.interposer.dll`):** Confirm `CreateSwapChainForHwnd` captures the wrapped swapchain early without flickering or breaking DLSS/FSR Frame Generation.
- **HDR10 (`R10G10B10A2_UNORM`) / scRGB (`R16G16B16A16_FLOAT`):** Toggle HDR and resize/Alt-Tab once in-game to verify backbuffer RTV release before `ResizeBuffers` / `ResizeBuffers1`.
- **Overlay is on by default.** Check on Day 1 that recon logs show `overlay queue bound` (the swapchain's creation queue) and `swapchain vtable hooked from game swapchain`, with AMD and with frame generation on and off. If anything conflicts, turn it off (`FX-E310`) while keeping Tier 1/2/3 mods active:

  ```toml
  [ui]
  overlay_enabled = false
  ```

- **Late boot.** If the runtime arrives after the game created its swapchain (fallback thread or the 5 s safety net), recon logs `late boot: no swapchain creation observed; Present hooked from a probe swapchain`. Present still runs our frame work, but the overlay stays off for that swapchain because its creation queue is unknown. If you see this on the real game, record which boot path was used (`FABLEX_PROXY_BOOT`).

See [FX-E* Error Code Catalog](/reference/error-codes/) and [Fault Isolation & SEH Crash Bundles](/architecture/fault-isolation-and-seh/) if any runtime fault or SEH bundle (`_runtime/crash_reports/crash_report_<timestamp>.zip`) appears.

### 2. Inspect Live `.bxml` & `.slt` Game Files

Use `fablex inspect` directly against live archives extracted or mounted from your Fable installation:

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

### 3. Smoke-Test One Reference Mod per Tier (`examples/`)

Validate, diff, and package one reference mod for each tier (Tier 1 data patches, Tier 2 Lua, Tier 3 native). The [example gallery](/examples/gallery/) lists every example; `python3 scripts/onboarding/check_examples.py` builds and runs all of them against the mock.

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

### 4. Survey the Game's Types with the Explorer

Press **F9** (or run `types` in the console) and fill in the survey in [Game Object Explorer: release-day survey](/reference/explorer/#release-day-survey): how many RTTI types there are, whether the engine has its own type registry or reflection tables, whether the game database can serve as the data explorer, and which singletons hold the player and world. The self-test case `explorer.index` reports the type count and confirms memory reads work.

## Week One: Gameplay Seams to Map

After the lifecycle IDs (#141), the week-one gameplay recon (#147) also looks for these seams. Each one is a place many unrelated mods want to observe or adjust, so each becomes an address-library ID candidate and, later, a core event or value pipeline. Record classes, vtables and candidate IDs only, under the usual rule: no game code, string dumps or binaries in the repo.

| Seam | What to find | Who needs it |
| :--- | :--- | :--- |
| Damage calculation | The function that turns an attack into a final damage number, with attacker, target and damage kind | Damage multipliers, difficulty mods, god mode, combat overhauls. A [value recipe](/reference/address-library/#prices-damage-and-other-values) turns it into `fablex.pipeline("combat.damage")` |
| Lethal transition | Where an actor goes from "damaged" to "dying", before death is final | Essential NPCs, bleed-out and revive mods, kill cams |
| Equip change and its reason | The equip/unequip path, and what caused it (player, script, cutscene, death, swap) | Outfit managers, transmog, body frameworks reapplying after a change |
| Finisher start | The entry point of finishing moves and paired kills | Animation replacers, finisher toggles, photo modes |
| Per-instance item IDs | Whether each item in an inventory has its own ID, and where it lives | Item enchant and rename mods, per-item co-save data |
| Indoors flag | How the game knows the player is inside a building or dungeon | Weather and lighting mods, survival needs, camera mods |
| Actor list for radius queries | The loaded-actor list or spatial grid near the player | Area effects, NPC overhauls, "who is nearby" queries |
| Game clock and time skips | The in-game clock. FableExt works the skips out from it, so the sleep, wait and fast-travel paths are only needed to know the reason | `fablex.world.game_time_hours()` and `fablex.world.on_time_skipped` (#166) |
