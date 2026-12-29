---
title: Can you mod Fable (2027)?
description: Modding the new Fable should be possible on PC once it is out, with community tools such as FableExt. No official mod tools are announced. Which versions, what kinds of mods, and the older games.
---

**Modding *Fable* (2027) should be possible on PC once the game is out, using tools made by the community.** Playground Games hasn't announced any official mod tools. [FableExt](/getting-started/what-is-fableext/) is a free, open-source modding framework being built for the Steam version. It hasn't been tested in *Fable* yet, because the game isn't out.

This page is about the new *Fable* from Playground Games. If you want to mod one of the original games, go to [the older Fable games](#can-you-mod-the-older-fable-games).

## Are there any Fable mods yet?

Not for the new game. Early Access starts on February 18, 2027, and the full release is on February 23, 2027. Nobody can test a mod in the game before then.

You can still start writing one. The [tutorials](/tutorials/) cover data files, textures, Lua, Rust and C++, and FableExt's tools include a small mock game for quick checks. You'll need to test your mod in *Fable* itself before you publish it. The [Status](/status/) page shows which parts of FableExt have been tested, and where.

## Does Fable have official mod support?

None has been announced as of December 2026. The game runs on ForzaTech, the engine behind the *Forza* games, and there is no public editor for it like the Creation Kit for *Skyrim*.

Mods don't always need official tools. *Skyrim*'s script extender (SKSE) and *Cyberpunk 2077*'s RED4ext were both made by players, and many mods for those games depend on them. FableExt is meant to do the same job for *Fable*.

## What kinds of mods will be possible?

FableExt is being built to support these:

- **Cheats and gameplay changes**, such as adding items or changing health and damage, written in Lua.
- **Changes to game data**, such as prices and stats.
- **New textures, models, bodies and outfits.**
- **Larger mods** in Rust or C++ that call the game's own functions.

We can't promise all of it will work on the first day. Each game feature has to be found in the finished game before mods can use it, and some of *Fable*'s files may be locked in ways we haven't seen yet. We also don't know how practical new quests or new areas will be.

## Which versions of Fable can you mod?

| Version | Will FableExt work? |
| :--- | :--- |
| PC, Steam | Planned. This is the version FableExt is being built for |
| PC, Microsoft Store or Game Pass | Not supported |
| Steam Deck and Linux (Proton) | Untested and not supported |
| Xbox Series X/S and PlayStation 5 | No |

If you plan to use mods built on FableExt, you'll need the Steam version.

## Can you mod the older Fable games?

Yes, with different tools. FableExt doesn't work with any of them.

- ***Fable: The Lost Chapters***: [EgoCore](https://github.com/eeeeeAeoN/EgoCore) edits the game's files and manages mods.
- ***Fable Anniversary***: the free [Modding DLC](https://store.steampowered.com/app/319120) on Steam is an official editor for the game's art and animations. Players share mods on [Nexus Mods](https://www.nexusmods.com/fableanniversary).
- ***Fable II***: [Archon's Toolbox](https://github.com/JustSomeGuy1234/Archons-Toolbox) manages Lua mods.
- ***Fable III***: look at the game's page on Nexus Mods.

## How do I get ready to play with mods?

You don't need to install anything before the game is out. When FableExt is released, it will be on the [Download & releases](/releases/) page, and the [install guide](/getting-started/install-for-players/) explains how to set it up.
