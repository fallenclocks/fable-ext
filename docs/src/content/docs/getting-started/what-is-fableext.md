---
title: What is FableExt?
description: FableExt is the open-source modding framework, script extender and address library for Fable (2027) on PC. Which Fable it supports, when it comes out, and how it fits with MO2 and Vortex.
---

**FableExt is an open-source modding framework, script extender and address library for *Fable*, the 2027 action RPG from Playground Games, on PC (Steam).** Other Fable mods install on top of it. It loads Lua scripts and native plugins written in Rust or C++, replaces game files and bodies while the game runs, gives mods an in-game settings menu, and keeps most mods working when the game updates.

This page answers the common questions about FableExt. For modding the game in general, see [Can you mod Fable (2027)?](/getting-started/can-you-mod-fable/) If you already know Skyrim or Cyberpunk 2077 modding, see [Coming from Skyrim or Cyberpunk?](/getting-started/coming-from-other-games/) for how FableExt maps to SKSE, Address Library and RED4ext.

## Which Fable does FableExt support?

Only *Fable* (2027), the Playground Games reboot, on PC through Steam. It does not work with the older games, which have their own modding tools:

| Tool | Game | What it is |
| :--- | :--- | :--- |
| **FableExt** ([fablex.dev](https://fablex.dev/)) | *Fable* (2027), PC (Steam) | Modding framework, script extender and address library for Lua, Rust, C++ and data mods (being built before launch) |
| [EgoCore](https://github.com/eeeeeAeoN/EgoCore) | *Fable: The Lost Chapters* | Asset and archive editor and mod manager |
| [Archon's Toolbox](https://github.com/JustSomeGuy1234/Archons-Toolbox) | *Fable II* | Mod manager for Lua script mods |

FableExt is not affiliated with these projects. For *Fable Anniversary* and *Fable III*, look at those games' pages on Nexus Mods.

Within the 2027 game, FableExt supports the Steam version only. The Microsoft Store and Game Pass versions are not supported, and Steam Deck and Linux (Proton) are untested and not supported. It is for single player only.

## When does FableExt come out?

*Fable*'s Early Access starts on February 18, 2027, and the full release is on February 23, 2027. FableExt is being built ahead of that, and nothing has been tested on the real game yet. The first release will follow once it has been tested on the game. The [Status](/status/) page shows where things stand, and [Download & releases](/releases/) lists every release.

## Is FableExt free and open source?

Yes. The code is on [GitHub](https://github.com/fallenclocks/fable-ext). The runtime is under the MPL-2.0, and everything a mod links against or copies (the SDK, headers, Lua stubs, schemas and examples) is under the MIT license, so your mod can use any license you like. See [Licensing](/reference/licensing/).

## Is it official?

No. FableExt is an unofficial fan project, not affiliated with, endorsed by or sponsored by Microsoft, Xbox Game Studios or Playground Games.

## What can mods do with it?

- **Data and asset mods** without code: replace textures, models and other files, and change game data such as prices and stats with small patches that stack with other mods. See [Your first data mod](/tutorials/first-data-mod/).
- **Lua scripts**: cheats, gameplay tweaks and new features through the [Lua API](/reference/lua/). See [Your first Lua mod](/tutorials/first-lua-mod/).
- **Native plugins** in Rust or C++ through a C ABI. See [Your first Rust mod](/tutorials/first-rust-mod/) and [Your first C++ mod](/tutorials/first-cpp-mod/).
- **Body and outfit replacement** at runtime, with no BodySlide-style rebuild step. See [Replace a body mesh](/cookbook/replace-a-body-mesh/).
- **Mod settings** in an in-game menu, built from each mod's settings file. See [Settings menu](/reference/settings-menu/).

## Do mods break when Fable updates?

Usually not. Mods ask for game functions by name (an ID), and FableExt's ID table maps each name to its place in the current game version. After a game patch a new ID table is published, and most mods keep working without an update. See [When Fable updates](/getting-started/game-updates/) and [Address library & hooks](/reference/address-library/).

## Which mod manager should I use?

We recommend [Fable Mod Manager](/mod-manager/), which is made for FableExt and installs it for you. It is an early test build (pre-alpha), so expect problems.

FableExt also works with Mod Organizer 2, through a plugin it ships, and you can install it by hand. Vortex needs a Fable game extension before it can manage the game, and FableExt doesn't ship one. If Vortex doesn't list Fable yet, use Mod Organizer 2 or install by hand. See [Install FableExt](/getting-started/install-for-players/).

## Does FableExt contain game code?

No. FableExt contains no game code or game files. Its ID tables hold only names, offsets and short search patterns that find the game's functions while it runs. Downloads are not code-signed, but each release lists SHA-256 hashes so you can [verify your download](/getting-started/verifying-downloads/).

## Where do I get help?

Start with [Troubleshooting](/getting-started/troubleshooting/), then see [Getting help](/getting-started/help/). For more player questions (Steam Cloud, achievements, crash reports), see the [Player FAQ](/getting-started/faq/).
