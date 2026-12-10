---
title: Runtime Boot & Config
description: How fablex_core boots inside the game, and the keys in FableExtMods/_config/fablex.toml that control it.
---

All runtime settings live in `FableExtMods/_config/fablex.toml`. FableExt does not read environment variables for these, because Steam relaunches the game and drops them.

## Two-stage boot

The proxy (`version.dll`) loads `fablex_core.dll` while the game is still starting, under the loader lock. Only safe work happens there.

1. **Stage 0** (inside the proxy's bootstrap): checks the executable against the allowlist, reads config, identifies the game build, resolves mods, disables only the mods that fail checks, materializes the VFS and installs hooks. Logs `FX-I001`.
2. **Stage 1** (on the first DX12 Present, on the render thread): opens the co-save store, loads native plugins, then Lua mods, then runs `on_init` and `on_world_pre_init`. Logs `FX-I003`.
3. **Every frame**: each Present ticks the runtime with the real frame time (clamped to 0.25 s). Scripts never tick from a timer.
4. **World ready**: fires once when the game reports the world is loaded (`FX-I004`).
5. **Exit**: an `ExitProcess` hook flushes co-saves and shuts mods down (bounded to 2 seconds).

If no Present arrives within `boot.stage1_fallback_seconds`, Stage 1 runs anyway so the logs show what happened (`FX-W003`).

## Keys

```toml
[boot]
# Only boot inside these executables (case-insensitive). Omit to allow any
# executable except known crash reporters and launchers.
allowed_exes = ["Fable.exe"]
# Seconds to wait for the first Present before running Stage 1 anyway. 0 disables.
stage1_fallback_seconds = 30

[ui]
overlay_enabled = false   # FX-E310 when off

[dev]
# Watch mods' scripts/ folders and hot-reload Lua on change. Off for players.
hot_reload = true
# Test beds only: fire world-ready after this many frames.
world_ready_after_frames = 600
# Pretend to be this game build when checking game_build_range.
game_build_override = "1.0.0.0"
```

The executable name for Fable is not confirmed until Early Access, so the shipped config leaves `allowed_exes` unset (any executable except the built-in deny list).

## Co-saves

When the game saves to `<save>`, FableExt writes `<save>.fablex` next to it with an atomic replace. When the game loads `<save>`, the matching co-save is loaded; a missing one starts empty and a corrupt one is renamed to `<save>.fablex.corrupt` (`FX-E403`). The co-save format is `0.x` and may change before 1.0.

The save, load and world-ready hook points in the game are wired through the address library once Fable's build is available.
