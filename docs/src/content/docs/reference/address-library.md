---
title: "Address Library (preview)"
description: Conceptual guide to the FableExt address library for mod authors, covering stable IDs, signature fallback, the ID data file, and game updates. Preview; no final API.
---

:::caution[Preview]
The address library is still being built (issues #1 to #5) and its API is **not final**. This page explains the ideas only. It lists no concrete function signatures, IDs, or file formats on purpose, because they will change. Do not code against anything you infer from here.
:::

## Why it exists

Native code that touches a game needs to find functions and data inside the game executable. Hard-coding raw offsets breaks on every game update. The address library replaces offsets with **stable IDs**: your code asks for a name or ID, and the library tells you where that thing lives in the build that is running.

## Concepts

**Stable IDs instead of offsets.** A mod refers to a thing by ID. The same ID keeps meaning the same thing across builds, even though its location moves. You never store an address in your mod.

**Per-ID signature fallback.** Each ID can carry a byte-pattern signature as a fallback. If an ID has no entry for the running build, the library can try to find it by its signature. This is decided per ID, so one unresolvable ID does not take down the rest. An ID that cannot be resolved is reported as unresolved rather than guessed.

**The ID table is a separate data file.** IDs and their per-build locations ship as a data file, not compiled into the framework. Updating it does not require rebuilding the framework or your mod. Mods do not embed it.

**Game updates.** A minor game update can usually be handled by refreshing the data file. A major update can invalidate IDs or change what they mean. After a major update, the framework refreshes its IDs and **old mods may be marked incompatible** until their authors verify them (see `game_build_range` and [`FX-E103`](/reference/error-codes/); unresolved signatures are reported as [`FX-E302`](/reference/error-codes/)).

## What you can see today

The console core has an `ids` command that lists IDs with a resolved or unresolved status; see [Console commands](/reference/console/). The Lua gameplay API ([Write a cheat mod](/cookbook/write-a-cheat-mod/)) addresses items and stats by string name for the same reason: the name is the contract, the number behind it is an implementation detail that changes when the build is mapped.

## What authors should do now

- Prefer the higher-level APIs (Lua, data patches) over raw native access.
- Never hard-code addresses or offsets.
- Treat every resolution as fallible, and check availability first.
- Declare `game_build_range` honestly so your mod is flagged, not crashed, after a major update.
