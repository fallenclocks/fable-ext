---
title: Experimental features
description: The parts of FableExt that do nothing in Fable yet, why they are in the docs, and what to use instead in a mod for launch.
---

Some of FableExt was built before the game was out, and the part that talks to the game is still missing. These features run in the mock game (`fablex run`), but **they do nothing in *Fable* yet**. If you want your mod to work at launch, don't depend on them.

They are different from features that wait for the [ID table](/reference/address-library/), such as god mode or adding gold. The code for those is finished, and each one starts working when the table says where to find it in the game. An experimental feature needs a new version of FableExt too.

## What is experimental

| Feature | In Fable today | Use this instead |
| :--- | :--- | :--- |
| [New items](/cookbook/add-a-new-item/) (`content/*.json`, `fablex.content`) | FableExt reads and checks the items, and doesn't create them in the game. | [Patch](/cookbook/tier1-patches-and-assets/) or replace an item the game already has. |
| [A different body for each character](/reference/character-data/) (`character/*.json`, `fablex.bodies`, `fablex.actors`, `fablex.tags`) | FableExt can't see the game's characters, so no body is assigned. | [Replace the body's mesh file](/cookbook/replace-a-body-mesh/). It changes every character that uses that file. |
| [Smooth body morphing](/cookbook/smooth-body-morphing/) (`fablex.morphs`) | Bodies don't change shape. | Nothing yet. |
| [Quest graphs](/reference/quest-graphs/) (`quests/*.json`) | A graph runs when your mod sends it events. It can't follow the game's own quests. | Keep your mod's progress in the [co-save](/reference/lua/cosave/). |
| [Changes to the world](/reference/spatial-deltas/) (`world/*.json`) | FableExt reads and combines the files, and doesn't place, hide or move anything. | Nothing yet. |
| Three [game actions](/reference/lua/act/): `set_npc_attitude`, `play_stock_emote` and `register_interact_prompt` | Each call returns `unavailable`. | Nothing yet. |
| The `ai_pause` and `equipment_hide` [leases](/reference/leases/) | Other kinds of lease work. These two are refused. | Nothing yet. |
| [RPG domains](/reference/rpg-domains/) (`fablex.domains`) | `nil`, or `NULL` in native plugins. | [`fablex.player`](/reference/lua/player/), [`fablex.inventory`](/reference/lua/inventory/) and [`fablex.pipeline`](/reference/lua/pipeline/) cover some of the same ground. |

## If you want to try one

You can write a mod with these features and run it in the mock game. File formats, function names and arguments may still change, and the release notes list each change.

Always check before you use one, so your mod still loads where the feature is missing. `fablex.has("content.items")`, `fablex.has("bodies.assign")` and `fablex.has("morphs.apply")` are `false` until that feature works in the running game. All the names are under [capability flags](/reference/abi-sdk-lua/#capability-flags).

When a feature works in *Fable*, we'll move its pages out of this section and update the [Status](/status/) page.
