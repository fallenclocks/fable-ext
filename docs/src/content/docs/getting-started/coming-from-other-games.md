---
title: Coming from Skyrim or Cyberpunk modding?
description: How FableExt's parts map to the Skyrim and Cyberpunk 2077 modding tools you may already know.
---

If you have modded Skyrim or Cyberpunk 2077, most of FableExt will feel familiar. The tables below match the tools you know to their FableExt counterparts. The match is only rough, so read the linked pages before you rely on a habit from another game. FableExt is an independent project and isn't affiliated with any of the tools named here.

## For players

| You know | In FableExt |
| :--- | :--- |
| SKSE / RED4ext: the base that other mods require | The FableExt runtime (`version.dll` plus the `FableExtMods` folder). See [Install FableExt](/getting-started/install-for-players/). |
| Address Library for SKSE Plugins | The **ID table**. It comes inside the FableExt download, so you don't install it separately. After a game patch, a new table is posted as its own small download (`fablex-ids-<game build>.zip`) and overrides the included one. You don't need new versions of your mods. See [When Fable updates](/getting-started/game-updates/). |
| MCM (SkyUI) / Native Settings UI | The [mod settings menu](/reference/settings-menu/) (F10). It is built into FableExt. |
| Cyber Engine Tweaks' console and overlay | The [in-game console](/reference/console/) and [overlay windows](/reference/overlay-windows/). |
| BodySlide build, Nemesis or FNIS run | Nothing to run. FableExt loads replacement files and bodies while the game is running, so you don't rebuild anything after adding or removing a mod. |
| Mod Organizer 2 and Vortex | [Fable Mod Manager](/mod-manager/) is recommended, but it is still an early test build. Mod Organizer 2 works too, and so will Vortex once it supports Fable. FableExt adds conflict checks and the [doctor](/getting-started/troubleshooting/). |

## For mod authors

| You know | In FableExt |
| :--- | :--- |
| SKSE plugins / RED4ext plugins | Native plugins in [Rust or C++](/cookbook/tier3-native-plugins/) against a C ABI. |
| Papyrus / CET Lua scripts | [Lua 5.4 mods](/tutorials/first-lua-mod/). The Lua is sandboxed: no file or OS access. |
| Address Library IDs (`REL::ID`) | Named IDs resolved through the ID table: `fablex.addr` in Lua, `resolve_id` in native code. See [Address library & hooks](/reference/address-library/). |
| SKSE co-save | One `.fablex` co-save for each game save, in `FableExtMods/_saves`. See the [co-save API](/reference/lua/cosave/). |
| ESP/ESL records, TweakXL / ArchiveXL | [New items and files](/reference/new-content/) (namespaced content records) and [patches](/cookbook/tier1-patches-and-assets/) that stack with other mods. |
| KID / SPID-style distribution, OBody-style body assignment | [Character data](/reference/character-data/): tags, rules and body packages. Preset pools and body-picking menus are left to framework mods built on top. |
| Mod-to-mod APIs (SKSE messaging, a framework's exported functions) | [Events and interop](/cookbook/expose-a-framework-api/). |
| "This plugin needs SKSE 2.2.x" | The manifest's `requires_fablex` (the FableExt versions a mod works with), `abi_version` for native plugins, and the [stability policy](/reference/stability/). |

## What is different

- **Steam version only.** The Microsoft Store and Game Pass versions are not supported.
- **Single player only.**
- **No game code in the download.** FableExt ships names, offsets and short search patterns for the game's functions. It doesn't include any game files.
- **One build of a native plugin works across game patches**, as long as the IDs it needs are in the new ID table and FableExt's ABI version stays the same.
