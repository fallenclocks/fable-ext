---
title: Install mods without a mod manager
description: How to install, switch off, update and remove FableExt mods with the small FableExt Mods app, and how to move to Vortex or Mod Organizer 2 later.
---

**FableExt Mods** is a small Windows app that installs, switches and removes mods. Use it if you don't have a mod manager. If you use Mod Organizer 2 or Vortex, install mods there instead: the two don't know about each other's files.

The app never goes online. It has no account, no update check and no Nexus login, so you download mods in your browser as usual.

## Get the app

1. [Install FableExt](/getting-started/install-for-players/#option-c-by-hand) by hand and start the game once.
2. Download the optional Diagnostics add-on (`fable-ext-<version>-win64-diagnostics.zip`) from [GitHub releases](https://github.com/fallenclocks/fable-ext/releases). The app is in it, not in the main download, because Nexus holds back files that contain a program.
3. Extract it into the game folder. You now have `FableExtMods\FableExt Mods.exe`.
4. Double-click it. Leave it in that folder: that is how it finds your game.

FableExt isn't code-signed, so Windows may show **Windows protected your PC** the first time. [Check the file](/getting-started/verifying-downloads/) first. If it matches, choose **More info**, then **Run anyway**.

## Install or update a mod

1. Close the game.
2. Choose **Install mod…** and pick the mod's `.zip`, or drop the `.zip` onto the window. For a `.7z` or `.rar`, unpack it yourself, then use **Install folder…**.
3. Read what the app shows: the name and version, problems it found, and whether the mod contains native code. Native code can do anything on your PC that the game can, so install it only if you trust where it came from.
4. Choose **Confirm install**. Nothing changes before that.

An update works the same way. The app shows the old and the new version, and the old one goes to the Recycle Bin. Your settings for the mod are kept.

## Switch a mod off

Clear the box next to the mod. It stays installed and doesn't load the next time you start the game. This is the same list as the switches on the in-game F10 page, so it doesn't matter where you change it. It also works while the game is running, for the next start.

If other mods need the one you switched off, the app names them. They won't load either.

## Remove a mod

Close the game and choose **Remove**. The mod goes to the Recycle Bin and its settings are kept.

Mods that you copied by hand, or that a mod manager put there, can only be switched. Remove them the way they were installed.

## When a mod does not load

The app shows the reason under the mod's name, with a code such as `FX-E101`. [Troubleshooting](/getting-started/troubleshooting/) explains every code. **Run doctor** checks the whole FableExt install, and **Copy report** copies the result so you can [ask for help](/getting-started/help/).

## Moving to Vortex or Mod Organizer 2 later

Remove your mods in the app first, then install them again in the manager. Otherwise you have two copies of each mod, and the manager can't update or remove the ones the app installed.

If you prefer a command line, [`fablex install` and `fablex mods`](/reference/cli/#installing-mods) do the same.
