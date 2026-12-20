---
title: Install FableExt for Fable (players)
description: The short install guide for players, with Mod Organizer 2, Vortex or by hand, checking the install, fixes and uninstalling.
---

FableExt is a requirement for other mods. It doesn't change the game by itself: install it once, then install the mods that need it. FableExt plays the role SKSE and Address Library play for Skyrim ([more on that](/getting-started/coming-from-other-games/)). This page is the same guide as the Install tab on FableExt's Nexus page. Mod authors and anyone who wants every detail should read [Installation (full reference)](/getting-started/installation/).

You need one download from the Nexus page (or [GitHub releases](https://github.com/fallenclocks/fable-ext/releases)): the **FableExt runtime** (`fable-ext-<version>-win64-runtime.zip`). It includes the ID table, the small data file that tells FableExt where things are in your version of the game.

After a game update, a new **ID table** (`fablex-ids-<game build>.zip`) is usually published within a day or two, before the next FableExt release. It's an optional, separate file: install it the same way as FableExt and it overrides the table that came with FableExt. You don't need to remove anything; FableExt always uses the newer table. See [When Fable updates](/getting-started/game-updates/).

## Before you start

- You need the **Steam** version of Fable on Windows. The Microsoft Store and Game Pass versions are not supported; FableExt detects them and stays off (`FX-E502`).
- FableExt is for **single player** only. It can't detect online sessions yet, so don't use it online.
- Find your game folder: in Steam, right-click Fable, then **Manage > Browse local files**. It's the folder with the game's EXE in it.

## Option A: Mod Organizer 2 (recommended)

1. Optional: install the **FableExt MO2 plugin** (`fable-ext-<version>-mo2-plugin.zip`) by extracting it into MO2's `plugins` folder, then restart MO2. It adds conflict checks and the doctor to MO2.
2. Create a Fable instance in MO2.
3. Copy **`version.dll`** from the runtime zip into the **game folder** itself. This is the one file MO2 can't place for you, because it must sit next to the game's EXE.
4. Install the **runtime zip** in MO2 like any other mod (**Install a new mod from an archive**), and enable it. MO2 keeps the `FableExtMods` part; the extra files at the top of the zip are ignored.
5. Launch Fable from MO2.

**Updating FableExt (MO2):** replace `version.dll` in the game folder and install the new runtime zip in MO2 (replacing the old FableExt mod). Your settings and mods are kept: the runtime zip ships `fablex.example.toml` instead of `fablex.toml`, and the `fablex.toml` created on first launch lives in MO2's **Overwrite** (`_config/fablex.toml`).

After a game update, install the new ID table zip the same way and enable it. It doesn't conflict with the runtime.

## Option B: Vortex

Vortex needs Fable support before it can manage the game. That support is a Vortex game extension, which Vortex's team or the community usually publishes around a game's release; FableExt doesn't ship it. If Vortex doesn't list Fable yet, use Mod Organizer 2 or install by hand.

1. Download the runtime with **Mod Manager Download**, and enable it. (After a game update, do the same with the new ID table.)
2. Deploy. If Vortex doesn't put `version.dll` in the game folder, copy it there by hand from the runtime zip.
3. Launch Fable from Steam or Vortex.

**Updating FableExt (Vortex):** download the new runtime zip in Vortex and replace/update the existing FableExt mod, then deploy (and update `version.dll` in the game folder if Vortex does not manage root files). Your `FableExtMods/_config/fablex.toml` settings and installed mods are kept because the runtime zip never ships `fablex.toml`.

## Option C: by hand

1. Extract the **runtime zip** into the game folder. `version.dll` must end up next to the game's EXE, and a `FableExtMods` folder appears beside it.
2. Launch Fable.

**Updating FableExt (by hand):** extract the new runtime zip over the game folder and overwrite when asked. Your settings (`FableExtMods\_config\fablex.toml`) and mods are kept: the runtime zip ships `fablex.example.toml` instead of `fablex.toml`, and `fablex.toml` is only created on first launch (or by `Run-FableExt-Doctor.cmd`) when missing.

After a game update, extract the new **ID table zip** into the same game folder and let it merge with `FableExtMods`. It lands at `FableExtMods\_bin\fablex-ids.json`, next to the table that came with FableExt (`fablex-ids.bundled.json`), and FableExt uses whichever is newer.

Don't copy `fallback-winhttp\winhttp.dll` unless the troubleshooting page tells you to. Never have both `version.dll` and `winhttp.dll` from FableExt in the game folder.

## Steam Deck and Linux (untested)

Not tested and not supported: it may work, but please don't report problems there as FableExt bugs. If you want to try, install by hand (Option C), then add this to **Steam > Fable > Properties > Launch Options**:

```text
WINEDLLOVERRIDES="version=n,b" %command%
```

## Check that it works

- Double-click `FableExtMods\Run-FableExt-Doctor.cmd`. It checks the install and says what to fix. By default it creates `FableExtMods/_config/fablex.toml` if missing and preserves your edits. Run `fablex doctor --read-only` to check without writing files.
- Or start the game once and look in `FableExtMods\_runtime\logs\`: a new log file appears after the game starts.
- **Mod Organizer 2:** the `FableExtMods` folder is inside MO2's mods folder, not the game folder. With the MO2 plugin installed, problems show in MO2's **Problems** list. Otherwise open the FableExt runtime mod's folder in MO2 (right-click it, **Open in Explorer**) and run the `.cmd` from its `FableExtMods` folder. Logs and crash reports land in MO2's **Overwrite** after you start the game from MO2.
- Then start a mod that needs FableExt. If it loads, you're done.

## Checking the download (optional)

FableExt isn't code-signed. Every release lists SHA-256 hashes so you can check that your files match the public build. [Verifying downloads](/getting-started/verifying-downloads/) shows how, and what to do if Windows Defender holds `version.dll` for a moment on first launch.

## If something goes wrong

| What you see | What to do |
| :--- | :--- |
| Windows Defender removes `version.dll` | Check the file's SHA-256 against `SHA256SUMS.txt` on the release page, then allow it. [Verifying downloads](/getting-started/verifying-downloads/) shows the one command to run. |
| Mods say an ID is missing after a game update | Install the new ID table for your game build, or the newest FableExt. See [When Fable updates](/getting-started/game-updates/). |
| The game crashes on start | After two starts that crash before the game shows a picture, FableExt skips native plugins on the third start by itself. To start once with no mods at all, double-click `FableExtMods\Start-FableExt-SafeMode.cmd`; the start after that loads your mods again. If the game still crashes, delete `version.dll` to play without FableExt. Then run the doctor and [report the crash](https://github.com/fallenclocks/fable-ext/issues/new/choose) with the newest `crash_report_*.zip` from `FableExtMods\_runtime\crash_reports\`. Delete `crash.dmp` from the zip before you post it publicly ([why](/getting-started/faq/#what-is-in-a-crash-report)). |
| The log or doctor shows `FX-E502` | You have the Microsoft Store or Game Pass version, which isn't supported. |
| You want FableExt off for a while | Create an empty file named `DISABLE_FABLEX` in `FableExtMods\_config\`. Delete it to turn FableExt back on. |
| Anything else | [Troubleshooting](/getting-started/troubleshooting/) lists every code the doctor can show, and [Getting help](/getting-started/help/) says where to ask. |

## Uninstall

Delete `version.dll` and the `FableExtMods` folder from the game folder (in MO2 or Vortex, also remove the FableExt mod, and the ID table mod if you installed one). Your saves are untouched. FableExt's own save data sits in separate `.fablex` files next to your saves; you can delete those too.
