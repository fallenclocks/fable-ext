---
title: Set up Fable Mod Manager and add mods
description: Find your game, install FableExt, add your first mod and play Fable (2027) with Fable Mod Manager.
---

:::caution[Early test build]
[Fable Mod Manager](/mod-manager/) is a pre-alpha that has never run with the real game. Expect problems, and expect details on this page to change.
:::

## Download and open the app

1. Get the file that ends in `-win64.zip` from the newest [release on GitHub](https://github.com/fallenclocks/fable-mod-manager/releases).
2. Extract the whole zip into a folder of your choice. There is no installer.
3. Open `fable-mod-manager.exe` in that folder.

The app isn't code-signed, so Windows may warn you that the publisher is unknown. Only continue if you got the file from the link above. To check it, compare its SHA-256 hash with the `.zip.sha256` file next to it on GitHub. [Verifying downloads](/getting-started/verifying-downloads/#check-an-archive-before-extracting) shows how to get a hash.

## First start

Close the game, then open the app. **Home** shows a checklist with these steps:

1. **Find your game.** Pick the copy the app found, or choose the folder with `Fable.exe` in it. In Steam, right-click the game, then choose **Manage > Browse local files** to open that folder.
2. **Install FableExt.** Mods need it to run. The app can download it from GitHub, or use a runtime zip you already have. It shows which files it will add or replace before you confirm.
3. **Add a mod.** See below.
4. **Play.** Choose **Play with mods**. **Play without mods** starts the game without them.

If you don't have the game yet, choose **Open practice library** to try the app with four example mods.

## Add a mod

1. Download the mod, for example from its Nexus Mods page.
2. Choose **Add mod**, or drop the file onto the window.
3. Read the preview, then choose **Install**.

For a mod on GitHub, you can use **Add mod > Downloads** instead and paste the link of the release. The app shows the same preview before it installs the mod.

The app opens `.zip`, `.7z` and `.rar` files, and folders you have already unpacked.

A few files need unpacking first, for example with 7-Zip. The app tells you when that happens. Unpack the file, then add the folder. This applies to:

- files with a password
- archives split into several parts
- some older `.rar` files and some less common kinds of `.7z`
- mods with an installer that asks you to choose options (FOMOD): add only the folder you want

### Check what a mod can do

The preview shows what a mod has access to. A mod with **Full access** contains a DLL that FableExt loads, and it can do anything on your PC that the game can, so only install those from authors you trust. The preview also names other program files in a mod. The [player FAQ](/getting-started/faq/) explains the kinds of mods.

## Switch, order and change mods

- **Switches** turn a mod on or off without removing it.
- **Load order** is automatic. If two mods change the same thing, drag them to choose the order: the later mod wins.
- **Mod settings** are beside the list when you select a mod.

Changes apply the next time you start the game. Close the game before you install, update or remove a mod.

## Update or go back

**Settings > Updates** has updates for the app and FableExt. A test build of the app also offers you newer test builds. Updating FableExt keeps your mods, settings and saves, and the app can go back to the previous FableExt version.
