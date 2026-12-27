---
title: Runtime asset serving
description: How FableExt serves replacement meshes, textures and data to the game at runtime, with no archive rebuilds and no decryption keys.
---

Installing a body, outfit or mesh mod should only take copying files and starting the game, as with
OBody-style mods. There is no BodySlide- or Nemesis-style rebuild step, and FableExt never repacks
game archives.

## Why runtime serving

Forza Horizon 5, the closest public relative of Fable's engine, encrypts its archives and database
with TransformIT. Public tools can decrypt them but cannot encrypt them again, because the signing
keys are private. FableExt ships no keys at all. Instead of editing archives, it intercepts the
game's file requests and answers them with the mod's file.

## Two layers

| Layer | Where it hooks | Status |
| :--- | :--- | :--- |
| 1. Engine mount layer | ForzaTech's logical asset lookup, where `Media\...` paths resolve to archive offsets, after decryption | Hook point must be found on the real build (Day-1 recon) |
| 2. Loose-file fallback | `CreateFileW` and `IDStorageFactory::OpenFile`, above MO2's USVFS | Implemented in `forzatech-bridge` |

We prefer layer 1. It sees the logical asset path for every read, including files packed in
archives, and serves bytes in place of the decrypted payload. Layer 2 covers any asset the game
opens as a loose file, and works on day one without knowing the engine.

Both layers share one override table (`VfsOverrideTable`), so a mod mounts a path once and
whichever layer the game uses picks it up.

### Choosing on day 1

Run Recon Mode (see the [Day-1 recon triage playbook](/architecture/day1-recon-playbook/)) and
check the `CreateFileW` and DirectStorage logs:

1. **The game opens loose `Media\...` files.** Layer 2 is enough for those assets. Ship it.
2. **The game opens only archives.** Layer 2 never sees individual assets. Find the mount-layer
   function that maps a logical path to archive data (search for the asset path strings the
   game logs, then for their callers), add it to the address library, and route it through the
   same override table.
3. **Archives are encrypted per file.** Layer 1 has to hook after decryption, so the bytes the
   game receives are the mod's plain bytes. FableExt never needs to encrypt anything.

## Where a patch gets its original

A patch changes single values, so it needs the original file. If a mod ships the file, the patch is applied to that mod's copy. Otherwise FableExt looks for the game's own file at start-up, in this order:

1. The loose file at the target path, in the folder that holds `FableExtMods` or in the game's install folder.
2. A loose file in those folders whose path ends with the target.
3. A file in one of the game's `.zip` archives. The target must be the file's full path: inside the archive, from the archive's folder, or with the archive's name as a folder.

If several different files fit, FableExt uses none of them and logs `FX-W217`, because it can't know which one the game reads. It never decrypts a file, so a patch for an encrypted table logs `FX-W217` too. The original is read again at every start, so a game update takes effect at once. If a patch no longer fits the new file, that patch file is skipped with `FX-W218`.

Steps 2 and 3 read the list of files in the install folder. The game waits for this, so the search stops after 10 seconds.

A patched table from an archive is served through layer 2 until layer 1 exists. That works only if the game looks for a loose file before it reads the archive.

## Patching a database the game has open

Forza games keep much of their data in SQLite databases with the extension `.slt`. We don't know yet whether Fable does. With `[database] live_patches = true` in `fablex.toml`, a patch can change values in one. The setting is off by default, because it has not been tried in Fable.

```json
{
  "schema_version": 1,
  "target": "Media/Data/Game.slt",
  "operations": [
    { "op": "multiply", "path": "Items[@Name='Sword']/@Cost", "value": 0.5 }
  ]
}
```

The path names the table, the row and the column. Only `set`, `set_if_default`, `add`, `multiply` and `clamp` work, and only on cells that exist: rows can't be added or removed.

FableExt finds the SQLite library in the game's EXE, or in a DLL in the game's folder, by the list of functions SQLite carries for its extensions. This needs no address library entry. It then hooks `sqlite3_step`, `sqlite3_exec`, `sqlite3_close` and `sqlite3_close_v2`. Without a `.slt` patch, and with `list_tables` off, it neither searches nor hooks.

Just before the game first reads a patched table, FableExt adds a temporary copy with the new values to the game's connection. SQLite looks for temporary tables first, so the game's own queries read the copy. The copy keeps the row numbers and indexes, and lives in memory. FableExt never writes to the file or to the original table.

| Case | What happens |
| :--- | :--- |
| The game writes to a patched table | FableExt removes the copy first, so the write reaches the original. The mods' values in that database are gone until the game opens it again. |
| The game is in a transaction, or another query is still running | FableExt waits for the next free moment. |
| A mod's patch does not fit the database | That mod's changes to it are skipped with `FX-W218`. Other mods keep working. |
| A table has more than 200,000 rows, no row numbers, a column named `rowid`, or links that SQLite checks | The database keeps the game's values, with `FX-W217`. |
| The game asks for `main.Items`, or reads through a view stored in the file | That query keeps the game's own values, with `FX-W217`. |
| The game read the value before and remembers it | It keeps the old value until it reads the database again. |

The game waits while a table is copied. A table of 150,000 rows took half a second, and tables of a few hundred rows took about a millisecond. After that the hooks cost well under a microsecond for each query.

If FableExt finds no SQLite library at start-up, it looks again for about a minute, in case the game unpacks its code or loads a library later.

### Finding the tables

Set `[database] list_tables = true` and start the game. FableExt writes `FableExtMods/_runtime/database/tables.json` with the target, tables and columns of every database the game reads. It holds names, types and the highest row number of each table, never a value from a row. `cannot_patch` says why a table can't be patched. Look at the file after the part of the game you want to mod has loaded, because a game can open more databases later.

### Encrypted databases

A game that encrypts its databases on disk has to open them itself to use them. FableExt works on the connection the game has opened, so patches and the table list work the same way. This was tried with SQLCipher, not with a commercial game. FableExt does not look for the key, does not save the key, and does not decrypt or copy a database file. Mods must not contain keys or decrypted game files either: ship the patch, not the data.

## Hook-path rules

File hooks run on the game's streaming threads, so they must be cheap and must not re-enter.

- **Precomputed index.** Mounting or unmounting rebuilds a `RedirectIndex` off the hot path and
  swaps it in atomically (`ArcSwap`). Lookups never take a lock.
- **One rebuild at boot.** Boot mounts every mod's files in a single batch
  (`EngineBridge::mount_virtual_overrides` / `VfsOverrideTable::mount_many`), so the index is
  built once and boot time grows linearly with the number of replaced files. Mounting files one
  at a time rebuilds the index each time. For 20,000 files that took about 8 minutes, against
  about 35 ms for the batch (release build). Lookups cost about 0.2 µs per file open at any size.
  `cargo test -p forzatech-bridge --release --test vfs_scale -- --ignored --nocapture` prints
  the benchmark.
- **No allocation.** `VfsOverrideTable::resolve_wide` takes the raw UTF-16 path straight from
  the hook. One right-to-left pass hashes every `\`-separated suffix; candidates are confirmed by
  a case-insensitive compare. The redirect target is stored as a NUL-terminated UTF-16 path, so
  the hook passes it to the original function without converting. Only Recon Mode logging
  allocates, and only when it is switched on.
- **Longest suffix wins.** `Media\Characters\Hero\body.modelbin` beats `body.modelbin`.
  Matching is case-insensitive for ASCII, `/` and `\` are interchangeable, and `\\?\` and
  `\??\` prefixes are ignored.
- **Re-entrancy.** `TL_IN_HOOK` stops a redirected open from being redirected again, which also
  keeps MO2's USVFS working.
- **Pre-materialized data.** Patched `.bxml`, binary `.xml` and `.str` files are written to `_runtime/cache/` at boot, as
  real `.bxml`, before streaming starts. Nothing is merged inside a hook.

## How we know a replacement was used

Every redirect raises a counter for its path: `VfsOverrideTable::hit_count(&VPath)`, or
`hit_counts()` for all of them. Counters survive unmount and remount. The engine contract suite uses
them to check that the game really loaded a replacement mesh, because a screenshot alone doesn't
show that.

## Whole-file replacement (body and outfit mods)

A body or outfit replacer ships the same relative path as the game asset under its mod's
`assets/` folder, for example `assets/Media/Characters/Hero/body.modelbin` with its textures
next to it. At boot FableExt mounts every file under `assets/` in load order; the last mod to
provide a path wins, and conflicts are reported by `fablex check` and in MO2.

## Later: morphs and animations

Runtime body morphs and outfit fitting (OBody-style sliders), and registering new animations
without a Nemesis-style generation step, both need the `.modelbin` skeleton, morph and
animation data mapped on the real game. They build on this layer and are tracked separately.

## What still needs the real game

- Whether Fable reads any assets as loose files, and through which API.
- The engine mount-layer function and its signature, for the address library.
- Whether assets are read through DirectStorage with `DSTORAGE_REQUEST_SOURCE_FILE`, in which
  case Layer 2's `OpenFile` hook applies, or from memory, in which case only Layer 1 does.
