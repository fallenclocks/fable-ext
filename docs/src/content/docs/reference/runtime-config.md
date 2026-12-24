---
title: Runtime Boot & Config
description: How fablex_core boots inside the game, and the keys in FableExtMods/_config/fablex.toml that control it.
---

All runtime settings live in `FableExtMods/_config/fablex.toml`. Use the file: Steam often relaunches the game itself and drops environment variables you set for it. A few environment variables are also read, as overrides for test beds and support: `FABLEX_DISABLE=1` (kill switch, `FX-E501`), `FABLEX_SAFE_MODE=1` (overlay safe mode — turns off only the DX12 overlay, same as `--mode safe-mode`; mods still load), `FABLEX_RECON=1` (same as `[fablex] recon = true`) and `FABLEX_MODS_DIR` (another `FableExtMods` folder). To start **without mods**, use `[boot] safe_mode` or `FableExtMods/Start-FableExt-SafeMode.cmd` below. The file settings work whether or not environment variables reach the game.

## Two-stage boot

The proxy (`version.dll`) loads `fablex_core.dll` while the game is still starting, but only after Windows has released the loader lock: `DllMain` itself never loads anything (see [Proxy boot](/architecture/vfs-and-directstorage/)). Only safe work happens this early.

1. **Stage 0** (inside the proxy's bootstrap): checks the executable against the allowlist, runs the safety gate (kill switch, Store/GDK build, known anti-cheat modules: `FX-E501` to `FX-E503`; online launch options: `FX-E504`; online sessions started inside the game are not detected yet) and stops before any hook if it refuses, reads config, identifies the game build, resolves mods, disables only the mods that fail checks, materializes the VFS and installs hooks. Logs `FX-I001`.
2. **Stage 1** (on the first frame tick, on the frame thread): re-runs the safety gate (an anti-cheat module may have loaded since Stage 0; a stricter verdict means no mods load this session), opens the co-save store, loads native plugins, then Lua mods, then runs `on_init` and `on_world_pre_init`. Logs `FX-I003`.
3. **Every frame**: the active tick source (the game's own `game.update` when the ID table has it, else `Present`) ticks the runtime on the frame thread with the real frame time (clamped to 0.25 s). Never rely on which OS thread the frame thread is; scripts never tick from a timer.
4. **World ready**: fires when the game reports that a world is loaded, again for each save the player loads (`FX-I004`).
5. **Exit**: an `ExitProcess` hook applies any queued lifecycle events (so a save written on the game's last frame still runs `on_save` and writes its co-save), sends `fablex.game.closing` to plugins and scripts, dispatches `on_shutdown`, flushes `fablex.jsonl` and co-saves (bounded to 2 seconds), and returns without unhooking or unloading native DLLs (so without calling a plugin's `on_unload`) while Windows terminates other threads. Full teardown (unhooking and DLL unload) is reserved for in-process restarts in tests and the mock game.

Early in Stage 0, FableExt creates `_config/fablex.toml` from the built-in defaults if the file is missing (the runtime zip ships only `fablex.example.toml`, so an update never resets your settings), and moves the last session's `fablex.jsonl` to `fablex.prev.jsonl`.

A setting or section that FableExt does not know does nothing. FableExt logs it as `FX-W005` with its line number. If the name looks like a typo, the message suggests the right one and also shows in the game. `fablex doctor` reports it too.

It then tidies `FableExtMods/_runtime/cache/`, so files left by removed mods or a crash never pile up. Loose files there are deleted each start. Five entries are kept: `build_identity.json` (saves hashing the game executable on every start), `game_archives.json` (the names of the patchable files in the game's archives, read again when an archive changes), and the content cache: `objects/`, `index.json` and `digest_memo.json`. The content cache holds patched documents, named by their BLAKE3 hash. They are built from mod files, or from the game's own files when a patch changes one. The game's file itself is never changed. FableExt decrypts nothing, so nothing in the cache comes from an encrypted file. Each object is checked against its hash when read and rebuilt if it does not match. An object that no start has used in more than 10 starts is deleted. A patched game file is deleted as soon as one start did not use it.

If a native plugin fails to load in Stage 1, that mod and its dependents are disabled and the data patches and VFS files mounted in Stage 0 are rebuilt without them (`FX-I005`).

The overlay is on by default. With both the overlay and recon off, only the Present hooks are installed, which is all the runtime needs to tick. Present is taken from the game's own swapchain when it is created. The resize, color-space and XInput hooks and the overlay's queue binding are only installed for the overlay or recon.

If no Present arrives within `boot.stage1_fallback_seconds`, Stage 1 runs anyway so the logs show what happened (`FX-W003`).

## Keys

```toml
[fablex]
# Recon mode: log imports, modules, swapchain and asset activity to
# _runtime/logs/recon_report.json for launch-day triage. Off for players.
recon = false

[core]
# Which plumbing FableExt runs on: "sledgehammer" (default), the shared runtime, or
# "fablex", FableExt's own, kept as a fallback. It covers boot (with the safety gate and
# the Stage 1 fallback), file and swapchain hooks, function hooks, the native-plugin
# crash guard, crash reports and the save boundary. The FX-I001 line names the runtime
# and lists the parts. Leave this out unless you are checking whether a problem comes
# from Sledgehammer. An unknown value logs FX-W004 and FableExt runs on the default.
# Mods see no difference.
# runtime = "sledgehammer"

[boot]
# Only boot inside these executables (case-insensitive). Omit to allow any
# executable except known crash reporters and launchers.
allowed_exes = ["Fable.exe"]
# Seconds to wait for the first Present before running Stage 1 anyway. 0 disables.
stage1_fallback_seconds = 30
# Boot safe mode: "off" (default), "no_mods" (FableExt starts and logs with zero mods
# loaded), or "no_native" (Lua and data mods load, native DLL plugins are skipped).
# Distinct from FABLEX_SAFE_MODE=1, which only turns the DX12 overlay off.
# For a one-shot launch without mods, double-click FableExtMods/Start-FableExt-SafeMode.cmd.
safe_mode = "off"
# What runs mods every frame: "auto" (default) uses the game's own update function when the
# ID table has it (`game.update`), else DX12 Present. "present" never uses it, and
# "game_update" warns when it is missing (FX-W060). While the game does not call its update
# function for a second, as in some menus, Present runs the mods.
tick_source = "auto"

[ui]
overlay_enabled = true    # the default; false turns off the F10 menu, console and warnings (FX-E310)
console_enabled = true    # the in-game console window (needs the overlay)
console_hotkey = "Grave"  # key that opens it: "F1", "Insert", "Ctrl+Shift+K", "~" ...
explorer_enabled = true   # the game object explorer window (needs the overlay)
explorer_hotkey = "F9"    # key that opens it
# Merge Windows' own fonts for accented Latin, Greek, Cyrillic, Japanese, Chinese and
# Korean into the overlay, so mod names and settings in those scripts aren't boxes.
fallback_fonts = true
# A font file of your own (.ttf, .otf or .ttc), used first for every script.
# fallback_font_path = "C:\\Fonts\\NotoSansCJK-Regular.ttc"
ui_scale = 0.0            # 0 = follow the Windows display scale; otherwise 0.5 to 4.0
font_size = 16.0          # overlay text size in pixels, 10 to 36
persist_layout = true     # remember window positions in _config/imgui.ini
gamepad_menu_chord = "LB+RB+Back" # controller buttons that open the settings menu; "" = none
# locale = "de"           # language for mod settings pages; leave out for automatic

[settings_menu]           # optional mod settings menu; needs the overlay
enabled = true
hotkey = "F10"
pause_menu = "auto"       # "auto" | "overlay" | "off"; see reference/settings-menu

[safety]
kill_switch = false       # true = FX-E501, fable-ext stays off (also: an empty
                          # _config/DISABLE_FABLEX file, or FABLEX_DISABLE=1).
                          # true still counts when another line in this file is broken
allow_store_build = false # Store/Game Pass builds are refused (FX-E502). Not supported: setting this to true is for maintainers' tests only
# true = nothing may patch functions of the game itself. For a game or patch that closes
# when its code changes. Mods that need a hook say so and don't fully work; file
# replacements, data edits and everything else do. The hooks FableExt needs in Windows
# and DirectX stay.
block_game_hooks = false

[lua]
# Shared Lua time per frame, across all Lua mods. Once a frame's Lua work passes it, the
# remaining mods run next frame instead (their on_tick gets the combined dt). 0 = never defer.
# When many mods collectively saturate this budget without any single mod crossing slow_mod_ms,
# FX-W412 reports worst tick wait frames (starved = true at >= 10 frames) and top contributors.
frame_budget_ms = 2.0
# A single mod whose Lua work averages more than this per frame is slow: FX-W411, then throttled.
# Lower this (e.g. 0.5) on large 300-500+ mod lists if individual medium-cost mods cause deferrals.
# A native plugin above this for 120 frames in a row is reported once (FX-W413), never throttled.
slow_mod_ms = 1.0
# true = slow mods run every 2nd, 4th, then 8th frame until they are fast again (FX-I411).
# false = only warn.
throttle_slow_mods = true

[dev]
# Watch mods' scripts/ folders and hot-reload Lua on change. Off for players.
# hot_reload = true
# Test beds only: fire world-ready after this many frames.
# world_ready_after_frames = 600
# Pretend to be this game build when checking game_build_range. Without this or a
# file version in the game executable, build gating is skipped (FX-W002); Steam build
# ids are logged but never compared against game_build_range.
# game_build_override = "1.0.0.0"
# Reserved: hotkey for the console's action marks (`mark <action>`), which will write
# `_runtime/marks/<session>.jsonl` for Sledgehammer's discovery tools. Read but not used
# yet: the in-game recorder is not switched on. Unset by default.
# mark_key = "F8"

[lifecycle]
# The game's save folder (%VAR% expanded). Only needed to replace the one in
# the ID table (`save_folder`), which is right for most players.
save_dir = "%LOCALAPPDATA%\\Fable\\Saves"

[cosave]
# Keep an uninstalled mod's co-save data parked up to this total byte limit (16 MiB default).
# Setting orphan_keep_saves opts into age-based eviction instead.
parked_bytes_max = 16777216
# What to do when a loaded save's co-save does not match the save's hash: "warn" or "start_empty".
on_unpaired = "warn"
# Per-actor data limits for each mod: per actor (KiB) and across all actors (MiB).
# A write past either limit is refused (FX-W420).
actor_limit_kib = 64
mod_actor_limit_mib = 8
# Optional combined cap per mod. Uncomment to limit global and actor records together.
# mod_total_limit_mib = 8

[pipelines.winners]
# Optional player-pinned override winner per value pipeline seam:
# "economy.price" = "better_shops"

[supervisor]
# Per-mod fault supervision thresholds (counted in frames).
window_frames = 600
strikes_to_suspend = 3
suspend_frames = 600
max_suspensions = 2
forgive_frames = 36000

[vfs]
# true = refuse mod files whose container is a newer version than FableExt knows, or an
# encrypted `.slt`. false = use them and warn (FX-W431).
strict_format_check = false

[database]
# true = mods may change values in a SQLite database (`.slt`) while the game has it open.
# This hooks four functions of the SQLite library inside the game, and only when a mod has
# such a patch. Not tried in Fable yet. See architecture/runtime-asset-serving.
live_patches = false
# For mod authors: true = write the names of the tables and columns in the databases the game
# opens to _runtime/database/tables.json. Names, types and sizes only, never a value.
list_tables = false

[selftest]
# Test beds only: run the in-game self-test from _selftest/plan.json and write
# _runtime/selftest/results.jsonl. Written by the self-test script, never by players.
enabled = false
plan = "_selftest/plan.json"
```

Both `[lua]` times accept 0 to 100 ms. See [Keep frames smooth](/cookbook/tier2-lua-scripting/#keep-frames-smooth) for what mod authors should do.

The executable name for Fable is not confirmed until Early Access, so the shipped config leaves `allowed_exes` unset (any executable except the built-in deny list).

## Co-saves

**Recovery sessions.** With `[boot] safe_mode = "no_mods"` or the one-shot no-mods launcher, FableExt leaves co-saves and pending snapshots untouched. The save-folder observer stays off. The direct save notifications return a skipped-save error. World transitions still run. These restrictions apply only to `no_mods`.

Use a separate game save slot during recovery. If the game itself overwrites a slot, its original mod data can be stale on the next normal launch. The default `warn` policy loads that data with a warning. With `start_empty`, FableExt starts fresh. Under either policy it preserves a pre-recovery co-save before replacing it unless the current world restored that file. This also protects saves made before the first load or over another slot. For `hero.sav`, the backup of `hero.sav.fablex` is a hard link named `hero.sav.recovery-<checksums>.fablex.unread`. If it cannot preserve the data, it stops the co-save write. Back up the slot and any existing recovery file before moving either.

FableExt records the latest recovery start in `FableExtMods/_runtime/recovery_boundary.json`. The first subsequent normal launch advances the cutoff to that launch, then leaves it fixed. FableExt refuses to bind, discard or replace pending snapshots dated at or before the cutoff. Later interrupted saves remain eligible for recovery. This protection belongs to the installation. Moving only the saves omits the marker. Keep it with your backups. See [recovery troubleshooting](/getting-started/troubleshooting/#protect-saves-during-recovery) if a pending file blocks a write.

### Where co-saves are

FableExt keeps co-saves in `FableExtMods/_saves` and writes nothing in the game's save folder. Each folder that holds game saves has a subfolder there, with a `folder.txt` that names it. When the game saves to `hero.sav`, FableExt writes `hero.sav.fablex` in that subfolder with an atomic replace.

A co-save belongs to a save by its contents, not by its name: it holds the SHA-256 of the save. So a save that you or the game rename, copy or move keeps its mod data. If two playthroughs use the same file name, the co-save of the other one is kept as `hero.sav.<id>.fablex` and used again when its save is loaded. For each playthrough, FableExt keeps the newest 20 co-saves whose game save is gone and removes older ones at start-up.

Test versions of FableExt wrote `hero.fablex` next to `hero.sav`. Such a file is still read. The next save goes to `_saves`, and the old file stays where it is.

A missing co-save starts empty. FableExt tries to move corrupt data to `hero.sav.fablex.corrupt` (`FX-E403`). If a co-save cannot be read, the session starts empty and FableExt preserves the original as `hero.sav.fablex.unread` before the next write. Recovery files are never replaced: the next one is `hero.sav.2.fablex.corrupt` or `hero.sav.2.fablex.unread`, and so on. You can move or delete them. If FableExt cannot make the backup, for example on a full disk, that slot's co-save write is skipped. The co-save format is `0.x` and may change before 1.0.

Format v3 uses a 160-byte header with SHA-256 save-bytes binding, a per-mod schema-version ledger, and per-actor data keyed by each actor's persistent ID (`fablex.cosave.actor(id)` in Lua, `host.cosave()?.actor(id)` in Rust, `cosave_actor_get`/`set`/`delete` in C). Older v1 and v2 co-saves still load and automatically upgrade to v3 on the next save. Saves pair with their co-save via two-step `.fablex.pending` reconciliation (`FX-I034`, `FX-I035`); when a loaded save's hash does not match its co-save, `[cosave].on_unpaired` (`"warn"` or `"start_empty"`, `FX-W036`) controls the response and scripts can inspect `fablex.cosave.pairing()`. If a mod's installed `cosave.schema` version is lower than the save recorded, that mod is disabled for that save (`FX-E409`) while its newer data stays parked untouched.

If a schema downgrade or a failed migration disables a mod for the current save, its global and per-actor co-save data stays readable. Native writes and deletes return `ErrPermissionDenied`. Direct Lua co-save writes and deletes raise an error. Hot reload skips the disabled mod and preserves its existing Lua VM. Retry the reload after loading a compatible save. Saved morph writes, morph clears and body assignments return `nil, reason` in Lua. `fablex.bodies.clear` returns `false` and leaves the assignment in place. Transient morph writes with `save = false` remain available. Other mods can still write their own data. Loading a compatible save restores access, and loading the incompatible save again restores the protection.

`[cosave] mod_total_limit_mib` accepts positive whole MiB up to 64. Larger values are capped at 64. Missing, zero or negative values use 64 MiB to keep existing saves readable without imposing a smaller default. The same setting applies to `fablex run` through its config directory. The budget counts global keys (including `mod_id:`) and values, plus actor key slugs and values. Replacements charge only the difference. Actor limits still apply independently. The 16 MiB single-value limit and 64 MiB whole-file limit, including metadata and journal, still apply.

A lower budget never trims existing records. A mod over budget can read, shrink, delete or replace data without growth. Growth past the ceiling leaves the original record intact. Direct Lua writes raise an error and native writes return `ErrQuotaExceeded` (`FX-W420`). Use `perf` to check actor and combined usage. A migration that exceeds the budget rolls back and disables that mod for the save. Reduce stored data or restore a sufficient budget before reloading.

Before each save, FableExt drops per-actor data for actors the engine reports as gone (`FX-I032`). If the engine cannot list live actors yet, it keeps that data. If F10, a boot error, a downgrade or a failed migration disables an installed mod, FableExt preserves its saved schema and even the data for missing actors.

An installed mod's isolated inventory also stays in the co-save while the mod is disabled. On the next load, only active owners that pass migration can restore their items. Inventory restoration runs before load callbacks. If an item is unavailable, its saved count stays parked while other items from the same mod can change. Once a later load restores the item, its live count is authoritative again. If the inventory bridge fails, new co-save writes pause until a successful reload. A snapshot already captured successfully can still finish. If the inventory bridge was unavailable at load, a bridge that appears later cannot change saved item counts until the next successful load.

Uninstalled mods share a separate parking budget. FableExt evicts the least recently seen first (`FX-W037`) when they exceed `[cosave].parked_bytes_max` (16 MiB by default). Setting `orphan_keep_saves` also limits how many saves their data survives (`FX-I033`). Neither limit applies to installed mods disabled at boot or for this save. FableExt identifies installed mods by manifest ID, even when their folders have different names or the load order disables or omits them. An old F10 setting or load-order entry alone cannot keep an uninstalled mod's data indefinitely. If discovery cannot read a directory entry or identify a manifest's owner, FableExt logs a warning and defers cleanup for inactive owners. Active mods still save normally. Fix unreadable entries or broken links, move loose or nested manifests to `FableExtMods/<mod folder>/manifest.json`, and restart to resume cleanup. The console’s `perf` command shows each mod’s co-save usage.

The save, load and world-ready events come from three lifecycle IDs in the address library: `game.save_game`, `game.load_game` and `game.world_loaded`. When the ID table defines them for the running build, FableExt hooks those game functions itself (`FX-I060`) and applies each event on the next frame. Until then, `dev.world_ready_after_frames` stands in for world-ready on test beds. See [Lifecycle IDs](/reference/address-library/#lifecycle-ids).

### Delayed saves and unknown paths

A game's load function often gets a slot number instead of a path. FableExt then looks at which files in the save folder the game reads, from the moment that function is called until the world is ready. If the game reads exactly one save, that is the loaded one. If it reads several, FableExt cannot tell them apart: it logs that (`FX-W060`) and treats the load as unidentified. The save folder and the names of save files come from [`save_folder`](/reference/address-library/#save-folder) in the ID table.

If a load cannot be matched to a readable game save, FableExt detaches the previous co-save. Check file permissions and retry the load if the game file was locked. The newest file in a folder might belong to a different slot. Mods see an empty store with fresh pairing. New writes stay in memory and are discarded on the next load. FableExt pauses new co-save captures and disk saves (`FX-W060`), but previously captured snapshots can still finish. To resume, load a save that FableExt can identify.

If a save finishes after a load, FableExt can still pair its captured snapshot with the original save without running the new world's save callbacks or restoring old items into it. If the slot changed again, FableExt keeps the rejected snapshot as `hero.sav.fablex.pending.unread`, and further ones as `hero.sav.2.fablex.pending.unread` and so on. Each slot keeps its newest five. It does the same with the snapshot of an interrupted save that fits no game save, so an old snapshot never stops a new save or ends up with the wrong one. If hard links are unavailable, FableExt copies and flushes the snapshot before removing the original. If that fails, the original stays in place and the next save of the slot tries again. If a load arrives before FableExt can process a Level 0 write, it skips that capture (`FX-W060`).

When a save and a subsequent load reach the same frame, only an existing snapshot can be finalized. Bridges that report only after saving should send a before-save notification to capture the outgoing world. Otherwise FableExt leaves the previous co-save untouched and reports `FX-W060`. When several loads arrive in a frame, each retires its outgoing world. Only the final load can restore inventory, migrate data or run load callbacks. World-ready notifications before that final load are skipped. A subsequent save uses that world if the final load identified its file.

Bridges that mix queued hook events and direct notifications must send direct load, world-ready and after-save calls on the frame thread. Direct loads supersede earlier queued loads. Direct world-ready and after-save calls process queued loads first. A direct before-save call cannot run scripts to catch up, so it rejects the capture while a load is queued. Wait for the next frame before starting a new save.

**For players.** If FableExt cannot tell which world a save belongs to, it keeps the previous co-save. Wait for loading to finish and save again. If inventory restoration failed, reload a compatible save first.

**For bridge authors.** After a rejected before-save call, report completion even if it arrives after a load. FableExt ignores that write and its duplicates. Only a readable completion or a successful new before-save call resolves the rejection. A folder event alone cannot override it.

For denied after-only saves and ambiguous folder writes, the first readable observation identifies the skipped bytes if the file was unavailable. A later write with different bytes can resume saving. An explicitly ordered save after the final load in a batch can supersede a fresh folder observation from that batch.

For consecutive saves with identical bytes, send a fresh before-save notification or ensure FableExt observes a new write. A completion notification alone can look like a duplicate.
