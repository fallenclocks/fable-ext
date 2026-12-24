# Clean-room policy

FableExt is built without any of the game's own code or files. This keeps the project legal to publish, keeps it acceptable to Nexus Mods and GitHub, and means anyone can audit every byte we ship.

## Never commit, upload or attach

This applies to the repository, pull requests, issues, CI artifacts, CI logs, caches and release assets:

- Game executables, DLLs or any part of them (`.exe`, `.dll`, memory or process dumps, `.dmp` minidumps from a real game crash).
- Game assets, extracted or packed: archives (`.zip` / `.pak` from the game), meshes (`.modelbin`), textures (`.swatchbin`), materials, shaders, audio, strings, `.bxml` data tables.
- Decryption keys, signing keys, licence or DRM data.
- Decompiled or disassembled game code, and pseudo-code copied from a decompiler.
- Screenshots or logs that show any of the above in a readable form.

## What is allowed

- **IDs, addresses and short byte patterns.** The address library (`data/addrlib/fablex-ids.json`) holds ID names, RVAs and short signatures used to find functions again after a patch. These are facts about where code lives, not the code.
- **Format descriptions** written in our own words and code, and small hand-written test fixtures. A binary-looking fixture must be listed in the CI guard's allow list with a note on how it was made.
- **Names** of game functions, types and fields, and notes on what they do, written by us.
- **Names of tables and columns** in a game database that the game itself has open, with their types. Never the rows. This is what `[database] list_tables` writes. FableExt asks the game's own open connection. It never extracts a key, and never writes a decrypted copy of a database.
- **Hashes** of game files (SHA-256 of the EXE, used to recognise builds).

## Reading other projects' code

Several open-source projects for Forza games, which share the ForzaTech engine, are licensed under the GPL. Examples are the `forzatech-formats` crate on crates.io (by another author, not part of FableExt) and Forza Mods AIO.

- You may read them to learn facts about a file format: field order, sizes, magic numbers, compression.
- You may not copy or translate their code into this repository. FableExt is MPL-2.0 and MIT, and GPL code can't be relicensed. That includes copying with changed names, and asking an AI assistant to port it.
- Write down the fact in your own words first, then write the code from that note and from your own test files. Credit the project in `THIRD-PARTY.md`.

The Blender add-on is the one exception: it is GPL-3.0-or-later itself and lives in its own folder.

## How tools keep to it

- Recon, regeneration and self-test tools run on a maintainer's own machine or a self-hosted runner with a legally owned copy of the game. They write only IDs, hashes, names and our own reports. Hosted CI never sees the game.
- Crash reports and `fablex doctor` output name files and hashes but contain no game bytes, except `crash.dmp`, which holds game stack memory. Players are told to delete it before posting a crash report publicly, and it must not be attached to issues or pull requests.
- The CI job "Dependency Licenses & Repo Content Guard" fails a pull request that tracks a file with a game or binary extension, a Windows or Linux executable header (`MZ`, `ELF`) under any name, or any file over 1 MiB. The rules are in `scripts/ci/check_repo_content.py`.

## If something slips through

Don't just delete it in a new commit: it stays in history. Open a private security advisory (Security tab) or contact a maintainer, and we will rewrite history and rotate anything affected. The same goes for anything you notice in a release asset.

## Contributors

By opening a pull request you confirm the change is your own work (or properly licensed third-party work) and was not copied from the game, a leak, or a decompiler's output. Research notes from public sources are welcome; credit them in `THIRD-PARTY.md`.
