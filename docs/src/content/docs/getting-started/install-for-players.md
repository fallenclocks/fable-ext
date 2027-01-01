---
title: Install FableExt for Fable (players)
description: The short install guide for players, with Fable Mod Manager, Mod Organizer 2, Vortex or by hand, checking the install, fixes and uninstalling.
---

FableExt is a requirement for other mods and doesn't change the game by itself. Install it once, then install the mods that need it. If you know Skyrim, it does the job of SKSE and Address Library ([more on that](/getting-started/coming-from-other-games/)). This page is the same guide as the Install tab on FableExt's Nexus page. For every detail, see [Installation (full reference)](/getting-started/installation/).

We recommend [Fable Mod Manager](/mod-manager/), an app that downloads and installs FableExt for you ([Option A](#option-a-fable-mod-manager-recommended)). It is an early test build, so if you'd rather not test it, use one of the other options.

For the other options you need one download from the Nexus page (or [GitHub releases](https://github.com/fallenclocks/fable-ext/releases)): the **FableExt runtime** (`fable-ext-<version>-win64-runtime.zip`). It includes the ID table, the small data file that tells FableExt where things are in your version of the game. With Mod Organizer 2 you also need the **MO2 plugin**, a second small download.

After a game update, we may publish a new **ID table** (`fablex-ids-<game build>.zip`) before the next FableExt release. It's a separate, optional file. Install it as described under your option below. You don't need to remove anything first, because FableExt always uses the newer table. See [When Fable updates](/getting-started/game-updates/).

## Before you start

- You need the **Steam** version of Fable on Windows. The Microsoft Store and Game Pass versions are not supported; FableExt detects them and stays off (`FX-E502`).
- FableExt is for **single player** only. It can't detect online sessions yet, so don't use it online.
- Find your game folder: in Steam, right-click Fable, then **Manage > Browse local files**. It's the folder with the game's EXE in it.
- On Windows 11, check whether **Smart App Control** is on: open **Windows Security > App & browser control > Smart App Control settings**. If it is on, Windows can block FableExt, and it has no way to allow a single app. Read [Smart App Control](/getting-started/verifying-downloads/#smart-app-control-windows-11) before you install.
- Before installing with Mod Organizer 2, Vortex or by hand, check for `version.dll` and `winhttp.dll` next to the EXE. For updates, compare the installed proxy's SHA-256 with its entry in `FableExtMods/SHA256SUMS.txt` inside your verified **previous** runtime ZIP. Leave unfamiliar or modified DLLs in place and resolve any conflicts before continuing.

## Option A: Fable Mod Manager (recommended)

:::caution[Early test build]
The app is a pre-alpha that has never run with the real game. Expect problems, and back up your saves and mods first. It isn't code-signed, so Windows may warn you that the publisher is unknown.
:::

1. [Download the app from GitHub](https://github.com/fallenclocks/fable-mod-manager/releases): `fable-mod-manager.exe`, under **Assets** of the newest release. Move it to a folder of your choice.
2. Close the game and open the app. On **Home**, pick the copy of the game it found, or choose the folder with `Fable.exe` in it.
3. Choose **Install FableExt**. The app downloads FableExt from GitHub and checks it against the published hash. Before you confirm, it shows which files it will add or replace, and it tells you if another mod already uses `version.dll`.
4. Add your mods with **Add mod**, then choose **Play with mods**.

[Set up and add mods](/mod-manager/setup/) explains each step.

**Updating FableExt (Fable Mod Manager):** close the game and open **Settings > Updates**. Your mods, settings and saves are kept, and you can go back to the previous version.

After a game update, choose **Get game support…** when the app offers it. It finds and installs [the new ID table](/mod-manager/fix-a-problem/#fable-was-updated).

If you already use Mod Organizer 2 or Vortex for Fable, keep using it. Don't let two managers manage the same game folder.

## Option B: Mod Organizer 2

1. Install the **FableExt MO2 plugin** (`fable-ext-<version>-mo2-plugin.zip`) by extracting it into MO2's `plugins` folder, then restart MO2. MO2 doesn't know Fable without it, so you can't do step 2. It also adds conflict checks and the doctor to MO2.
2. Create a Fable instance in MO2.
3. [Verify the runtime ZIP](/getting-started/verifying-downloads/). Install it in MO2 with **Install a new mod from an archive** and enable it. MO2 keeps the `FableExtMods` folder contents.
4. If `version.dll` or `winhttp.dll` is already next to the game's EXE, stop. Leave unfamiliar files alone and check [proxy options](/getting-started/installation/#proxy-dll-selection-versiondll-vs-winhttpdll). Setup never replaces either file.
5. Put **`version.dll`** next to the game's EXE once. With the plugin, open **Settings > Plugins > Fable (2027) Support Plugin**, turn on `install_proxy_once`, then launch Fable through MO2. Choose the same runtime ZIP and confirm the destination. Canceling setup cancels that launch. Alternatively, copy the DLL from the top of the ZIP yourself and launch through MO2.

**Updating FableExt (MO2)**

With the game closed, move the old proxy to a backup folder only after verifying it belongs to FableExt. Replace the runtime mod in MO2 and repeat steps 4 and 5 with the new ZIP. Your settings and mods are kept: the runtime zip ships `fablex.example.toml` instead of `fablex.toml`, and the `fablex.toml` created on first launch lives in MO2's **Overwrite** (`_config/fablex.toml`).

Every profile shares the proxy. To undo the setup, move only the FableExt proxy out of the game folder. Starting the game or changing profiles won't put it back. Older automatic deployment settings are ignored. If one-time setup is unavailable, turn off `install_proxy_once` under **Settings > Plugins** and copy the file by hand as in step 5.

After a game update, install the new ID table zip in MO2 and enable it. It doesn't conflict with the runtime.

## Option C: Vortex

Vortex can't manage Fable until someone publishes a Vortex game extension for it. Vortex's team or the community usually does that around a game's release, and FableExt doesn't ship one. If Vortex doesn't list Fable yet, use one of the other options. (The `fable-ext-<version>-vortex-extension.zip` on GitHub releases is an optional conflict and doctor add-on. It doesn't add Fable to Vortex, and it does nothing until Vortex has a game ID for Fable.)

1. Download the runtime with **Mod Manager Download**, and enable it. (After a game update, do the same with the new ID table.)
2. Deploy. If Vortex doesn't put `version.dll` in the game folder, copy it there by hand from the runtime zip.
3. Launch Fable from Steam or Vortex.

**Updating FableExt (Vortex):** download the new runtime zip in Vortex and replace/update the existing FableExt mod, then deploy (and update `version.dll` in the game folder if Vortex does not manage root files). Your `FableExtMods/_config/fablex.toml` settings and installed mods are kept because the runtime zip never ships `fablex.toml`.

## Option D: by hand

1. Extract the **runtime zip** into the game folder. `version.dll` must end up next to the game's EXE, and a `FableExtMods` folder appears beside it.
2. Launch Fable.

**Updating FableExt (by hand):** close the game and move your verified old FableExt proxy to a backup folder. Extract the new runtime ZIP, replacing only known FableExt files. Stop if asked to overwrite a proxy. Your settings (`FableExtMods\_config\fablex.toml`) and mods are kept: the runtime zip ships `fablex.example.toml` instead of `fablex.toml`, and `fablex.toml` is only created on first launch (or by `Run-FableExt-Doctor.cmd`) when missing.

After a game update, extract the new **ID table zip** into the same game folder and let it merge with `FableExtMods`. It lands at `FableExtMods\_bin\fablex-ids.json`, next to the table that came with FableExt (`fablex-ids.bundled.json`), and FableExt uses whichever is newer.

Don't copy `fallback-winhttp\winhttp.dll` unless the troubleshooting page tells you to, and never have both `version.dll` and `winhttp.dll` from FableExt in the game folder.

## Steam Deck and Linux (untested)

FableExt has not been tested on Linux and we don't support it there. It may work, but please don't report problems as FableExt bugs. If you want to try, install by hand (Option D), then add this to **Steam > Fable > Properties > Launch Options**:

```text
WINEDLLOVERRIDES="version=n,b" %command%
```

## Check that it works

- Start the game once and look in `FableExtMods\_runtime\logs\`. There should be a new `fablex.jsonl` log file. Drop it onto [Read a log](/getting-started/read-a-log/) to see whether everything started properly.
- **Fable Mod Manager:** open **Fix a problem** and choose **Check my setup**.
- **Mod Organizer 2:** the `FableExtMods` folder is inside MO2's mods folder, not the game folder. With the MO2 plugin installed, problems show in MO2's **Problems** list. Logs and crash reports land in MO2's **Overwrite** after you start the game from MO2.
- If you want to run the doctor yourself (`FableExtMods\Run-FableExt-Doctor.cmd`) or get full `crash.dmp` files after a crash, also install the optional **Diagnostics & Crash Watcher** add-on (`fable-ext-<version>-win64-diagnostics.zip` from [GitHub releases](https://github.com/fallenclocks/fable-ext/releases)). It goes next to the runtime and doesn't conflict with any of its files.
- Then start a mod that needs FableExt. If it loads, you're done.

## Checking the download (optional)

FableExt isn't code-signed. Each release lists SHA-256 hashes so you can check that your files are the ones we published. [Verifying downloads](/getting-started/verifying-downloads/) shows how, and what to do if Windows Defender holds `version.dll` for a moment on first launch.

## If something goes wrong

| What you see | What to do |
| :--- | :--- |
| Windows Defender removes `version.dll` | [Verify the runtime ZIP](/getting-started/verifying-downloads/) against the release page's `SHA256SUMS.txt`. For the DLL itself, use the `version.dll` entry in `FableExtMods/SHA256SUMS.txt` inside that verified ZIP. Keep the file quarantined if you cannot verify it. |
| FableExt doesn't start and Windows says it blocked an app or a file | [Smart App Control](/getting-started/verifying-downloads/#smart-app-control-windows-11) is probably on. |
| Mods say an ID is missing after a game update | Install the new ID table for your game build, or the newest FableExt. See [When Fable updates](/getting-started/game-updates/). |
| The game crashes on start | After two starts that crash before the game shows a picture, FableExt skips native plugins on the third start by itself. To start once with no mods at all, create an empty file named `safe_mode_once` in `FableExtMods\_config\` (or double-click `FableExtMods\Start-FableExt-SafeMode.cmd` if you installed the optional Diagnostics add-on); the start after that loads your mods again. If the game still crashes, move the FableExt proxy out of the game folder to play without FableExt, then [report the crash](https://github.com/fallenclocks/fable-ext/issues/new/choose) with the newest `crash_report_*.zip` from `FableExtMods\_runtime\crash_reports\`. Built-in in-process reports have no `crash.dmp` and are safe to share directly; if you installed the optional Crash Watcher add-on, delete `crash.dmp` from the zip before posting it publicly ([why](/getting-started/faq/#what-is-in-a-crash-report)). |
| The log or doctor shows `FX-E502` | You have the Microsoft Store or Game Pass version, which isn't supported. |
| You want FableExt off for a while | Create an empty file named `DISABLE_FABLEX` in `FableExtMods\_config\`. Delete it to turn FableExt back on. |
| Anything else | [Troubleshooting](/getting-started/troubleshooting/) lists every code the log or doctor can show, and [Getting help](/getting-started/help/) says where to ask. |

## Uninstall

Close the game. Remove only the proxy you installed for FableExt after checking that it still matches your runtime ZIP. Leave modified or unfamiliar files in place. Remove the runtime and any ID table mod through the manager that installed them. For a manual install, back up the `FableExtMods` folder before removing it. The mod data of your saves is in `FableExtMods/_saves`: keep that folder if you may install FableExt again.
