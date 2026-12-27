---
title: Character extension points
description: The plan for the hooks and registries that body, morph, animation, physics and scene frameworks can build on without patching FableExt.
---

:::caution[Proposal: partly built]
This page is the plan for epic #82, "Character extension points". Tier A is built against the mock: interop and capability flags, per-actor co-saves and content rating (epic #95), and the character data layer (epic #96), which covers actor events with filters, shared tags and conditions, the exclusion list, body families, packages and rules, the `FX-?6xx` codes and `actor explain`. See [Character data](/reference/character-data/). Tiers B to D, and everything that touches the engine, still have to be confirmed on the real game during Early Access. Names and signatures may change.
:::

Character mods in other games are built in layers. A script extender and an address library sit at the bottom. Shared frameworks for body selection, body morphs, animation replacement, physics and scenes sit on top of those, and thousands of content mods require the frameworks. FableExt aims to be the bottom layer for Fable. It should give the framework layer every hook it needs, so that no framework has to patch the game or FableExt itself.

Everything here is **content-neutral**. FableExt ships no bodies, animations or scenes, and its APIs are named for what they do (`bodies`, `morphs`, `attachments`, `animations`). The same hooks can serve a muscle-definition body, an armor-fitting mod, a dance mod, a photo mode, a pregnancy or ageing overhaul, and mature-rated mods published on their own pages.

## Design rules

These rules apply to every extension point below. Most of them come from problems other games' modding communities have run into, listed in [Lessons from other ecosystems](#lessons-from-other-ecosystems).

1. **Overlays only.** Every character change is applied at runtime on top of the game's own state. What a mod sets goes into the co-save and never into the game's save. Removing a mod, or FableExt itself, returns every actor to vanilla.
2. **FableExt owns shared state.** It stores body choice, morph values, bone offsets, material layers, attachments and control locks per mod, and combines them. Mods don't write to the game's objects directly for these, so two mods can't overwrite each other unnoticed.
3. **FableExt reapplies changes.** The game rebuilds an actor's model when it streams in or changes equipment. After every rebuild, FableExt applies its registries again. A mod sets a value once and doesn't need a loop to keep it in place.
4. **Rules are data, evaluated natively.** Distribution, visibility and animation rules are data files read once at boot and evaluated in native code when an actor loads. Script callbacks are for exceptions, not for touching every actor. No Lua runs inside an asset, model or animation hook.
5. **Control is leased.** Anything that takes over an actor (AI lock, hidden equipment, camera, input) is a lease that one mod holds. FableExt releases it when the mod asks, when the mod is quarantined or unloaded, and when a save is loaded.
6. **Mods check capabilities instead of versions.** The engine side will arrive piece by piece after Early Access. Each piece is a named capability (`fablex.has("bodies.assign")`), so a framework can ship early and switch features on as they become available.
7. **Every result can be explained.** For any actor, FableExt can list which mod and which rule chose its body, morphs, attachments, animations and locks.
8. **An addition needs two unrelated users.** Anything new in FableExt must serve at least two unrelated kinds of mod, for example a cheat menu and a survival overhaul, or a body framework and a photo mode. If only one kind of mod would use it, it belongs in a separate framework built on the interop registry. Reviewers apply this test to every new API, event and registry.

## What the framework layer needs

The table maps each kind of framework in established modding ecosystems to the generic hooks it depends on.

| Framework role | Example in other ecosystems | Hooks it needs from the core |
| :--- | :--- | :--- |
| Runtime body selection | OBody NG: picks a body preset per NPC at runtime from JSON distribution rules, no rebuild | Body registry, per-actor assignment, tags and conditions, actor events, per-actor save data |
| Body shape and morphs | RaceMenu body morphs: named morph keys per actor, summed from several mods | Bone offsets, morph channels with per-mod keys, outfit fitting data |
| Extra skinned parts | Add-on skinned meshes shown or hidden per actor and per outfit | Skinned attachments, named attachment slots, equipment tags, extra bones |
| Skin and overlays | Texture sets per actor, tattoo and overlay layers | Per-actor material overrides, dynamically allocated overlay layers |
| Animation replacement | Open Animation Replacer: data-driven conditions choose replacement animations, no generation step | Animation registry, the shared condition engine (extensible by native plugins), play API, animation events |
| Secondary physics | Per-bone spring physics and collision run after animation, before skinning | Skeleton access, extra bones, a batched post-animation pose callback, collision shapes |
| Scene frameworks | Frameworks that pause AI, align actors, play multi-actor animations and move the camera | Actor control leases, alignment, a neutral multi-actor animation set format, camera, input capture, hide and restore equipment, facial expression and sound playback |
| Everything above | Frameworks exposing their own API to content mods | Versioned interop registry, capability flags, conflict reporting, shared exclusion list |

## Lessons from other ecosystems

Each row is a problem that character mods in other games still live with, and what we do here to avoid it.

| Pain point elsewhere | What caused it | Prevention in this plan |
| :--- | :--- | :--- |
| Every native plugin breaks on each game patch | Plugins held raw addresses | Address library IDs only (already in the core) |
| Script lag and save bloat from mods that touch every NPC | Per-actor script loops and "cloak" scans | Design rule 4: data rules evaluated natively at load |
| Removing a mod corrupts the save or leaves actors changed | State baked into the save | Design rule 1, plus co-save cleanup of keys whose mod is gone |
| A manual build step for bodies and outfits | Shapes baked into mesh files offline | Runtime application; bone-driven shape first (item 10) |
| Outfits that do not fit the body, and body "families" that split the outfit library | No shared way to say which body an outfit was made for | Body families and `fits` declarations (item 4) |
| One mod owns the skeleton file; everything else must match it or crash | Extra bones could only be added by replacing the file | Extra-bone registry merged by the core, checked at boot (item 10) |
| Equipment slot numbers reused by convention, so add-ons collide | A small fixed set of numbered slots | Named, registrable attachment slots (item 11) |
| A fixed number of overlay layers that mods fight over | Layer count set in a config file | Layers allocated on demand, keyed by mod (item 13) |
| Stutter when many actors load | Morphs applied on the main thread, all at once | Budgeted apply queue with caching (item 12) |
| Physics that collapses the frame rate in crowds, explodes after a teleport, or differs by frame rate | Per-actor callbacks with no budget, no reset signal, variable time step | Batched callback with a budget, distance cap, reset signal and fixed step (item 14) |
| Two physics mods driving the same bone | No ownership | Bone claims with reported conflicts (item 14) |
| Actors stuck, or equipment lost, after an interrupted scene | Locks and unequips were real game state owned by a script | Design rule 5; equipment is hidden, not removed (item 16) |
| Two scene frameworks with incompatible animation pack formats, so every pack is published twice | Each framework defined its own registry | One neutral multi-actor animation set format in the core (item 15) |
| Animation priority numbers that collide between packs | Priority was a bare number in a folder name | Namespaced IDs, explicit priority, reported ties (item 15) |
| "Why does this NPC look like this?" has no answer | No record of which mod did what | Design rule 7: `actor explain` in the console and crash bundle (item 5) |
| Every mod ships its own NPC exclusion list | No shared one | One shared exclusion list every registry honors (item 3) |
| Child-safety checks done by each mod, by matching names | No reliable way to tell an actor's age class | Age class as an engine-derived fact and built-in tag, so one rule line can require adults (item 3) |

## Recommended extension points, in priority order

The order depends on what can be built before the game is out and on what later items need. "Recon" means the engine side can only be confirmed on the real game, from Early Access on 18 February 2027.

Launch day is five days after first access to the game. What we can realistically have for launch is tier A plus whole-file replacement (#23). Per-actor features follow as recon confirms them, each behind its capability flag. We shouldn't promise anything from tiers B to D for launch.

### Tier A: build now, against the mock

**1. Versioned interop registry and capability flags (#79). Built.** Let a framework publish its own API for other mods, and let any mod ask what the core supports on this game build.
- Each mod has its own Lua VM, and only JSON crosses between them. `fablex.interop.provide(name, version, handlers)` registers named handlers. `fablex.interop.call(name, method, args)` sends JSON arguments, runs the handler in the provider's VM and returns a JSON result. The time counts against the provider's budget. Calls to a quarantined or missing provider return an error, and nested calls share the event bus depth limit.
- Native plugins use `query_interface(name, version_req)` in the C ABI, where `version_req` is a SemVer requirement such as `^1.2`, modelled on `query_domain`, and can serve Lua callers through the same registry.
- Interface names are `<provider mod_id>/<name>`, so two mods cannot claim the same name. Content mods depend on the framework through the manifest (`dependencies`), and can also list the interfaces they need in `requires_interfaces` (full name to SemVer requirement). FableExt checks versions at boot.
- `fablex.has(capability)` reports which engine-side pieces are live.
- *Built:* `fablex.interop.provide` / `call`, `fablex.has`, and `query_interface` in the C ABI (ABI 0.2). See [Expose a framework API](/cookbook/expose-a-framework-api/).

**2. Per-actor save data (#71). Built.** Extend co-saves so a mod can store data keyed by `(mod_id, persistent actor ID, slug)`. Body selection, morph values and attachments all need this.
- Cleanup does not depend on noticing when an actor is deleted. At save time, FableExt drops entries for actors the save no longer contains. Entries for a mod that is not installed are kept but not applied, and are removed after a configurable number of saves.
- A per-mod size limit per actor, reported in `fablex check`.
- *Built:* per-actor entries in `CoSaveStore` (`fablex-sdk/src/cosave.rs`) with save-time cleanup, reachable from Lua and the C ABI.

**3. Tags, the shared condition engine and the exclusion list. Built.** One vocabulary and one rule evaluator, used by body distribution, attachment visibility, material rules and animation replacement, so each framework does not invent its own.
- **Tags** are namespaced strings (`<mod_id>:<tag>`) that data files attach to actor templates, equipment items, body packages and animations. FableExt supplies a small set of facts as built-in tags (body type, species, faction, age class, equipment slot covered) and defines no tags for content.
- **Conditions** are a data format over actor facts, tags, equipment, state and weighted random choice, with explicit priority. Native plugins can register extra condition types.
- **Exclusion list.** One user-editable file, and a settings-menu page, lists actors, templates or tags that no registry may touch. Every registry honors it.
- Rule results are computed when an actor loads and cached per actor.
- *Built:* see [Character data](/reference/character-data/).

**4. Body registry: data side (#72). Built.** Mods register named body packages (`<mod_id>:<name>`: mesh, materials, optional shape defaults) in data files. FableExt builds the registry once at boot and loads mesh data lazily.
- A package declares a **family**: the mesh topology, UV layout and bone set it shares with other packages. Outfits, skins and attachments declare which families they `fit`. FableExt never pairs an outfit or skin with a family it does not fit. That actor gets the vanilla body instead, and the mismatch is reported.
- `fablex check` verifies that every file, bone and family a package refers to exists, so authors and players see a missing piece before the game shows a broken texture or crashes.
- The engine side is item 9 in tier B.

**5. Conflict reporting and `actor explain` (#80). Built.** Every registry reports overlaps the same way the VFS does: a diagnostic code, shown in `fablex check`, the crash bundle, and MO2 or Vortex. The console command `actor explain <actor>` lists, for one actor, the body, shape values, attachments, material layers, animations, bone claims and leases in effect, each with the mod and rule that set it.
- *Current code:* `fablex-scene/src/diagnostics.rs`, `FX-E209` / `FX-E407`.

**6. Content rating (#81). Built.** An optional, information-only `content_rating` in the manifest. See [Content rating and child characters](#content-rating-and-child-characters).

**7. Actor events, bus side (#70).** Events on the existing bus: `actor.model_ready` (fires after every model build or rebuild, the point where appearance can be changed), `actor.unloaded`, `actor.spawned`, `actor.equipment_changed`, `actor.appearance_changed`, `actor.died`.
- Subscriptions take a filter (tags or templates). FableExt checks it in native code before it builds any payload, because a town can stream in hundreds of actors and the bus serializes JSON for each subscriber. Payloads carry IDs only.
- Handles are generation-checked. A write to an actor that is not loaded is stored and applied at its next `actor.model_ready`.

### Tier B: first engine work after recon

**8. Actor identity and facts (#70).** A stable, save-persistent actor ID (not just the per-session `EntityHandle`), and read-only facts: base template ID, body type, species, faction, and an age class. Actors the game generates at runtime may have no stable ID of their own; the core then issues one and stores the mapping in the co-save.
- *Current code:* `EntityHandle` in `fablex-bridge-api/src/types.rs` (player is `1`), lifecycle hooks `on_world_ready` / `on_tick`.
- *Recon:* the actor class, its load and unload functions, the model build function, the equipment change function, and where persistent IDs live. All become address-library entries.

**9. Per-actor body assignment (#72).** Apply a registered body package to one actor.
- A byte-level file redirect cannot do this. Engines cache a loaded model by its path, so every actor asking for the same path would share the first variant served. Each package is therefore mounted under its own virtual path, and the hook changes which path an actor's model build asks for. The choice is read from a lock-free per-actor cache, so the hook doesn't evaluate rules or run Lua.
- Resolution is per actor, in this order: the user's exclusion list, an explicit assignment (`fablex.bodies.assign(actor, id)` or a user choice), the most specific matching rule, then rule priority, then load order. If two distribution mods overlap, a warning names the winner and both mods stay on. A mod can still declare an exclusive claim if it can't work alongside another.
- A stored assignment whose package is no longer installed falls back to vanilla and is reported.
- Distribution draws from a bounded pool of variants per area, because every distinct body is a separate mesh in memory and breaks batching. The pool exists in the code, but it has no cap and no player-facing setting yet. We'll choose the default once we can measure package memory on the real game.
- *Current code:* whole-file replacement through the VFS (`VfsOverrideTable`, `exclusive_paths`, `FX-E209`) stays as the simple path for "replace everyone's body". The parked character domain (`FableCharacterBridge::set_slot_mesh_override`) is the closest existing shape and should graduate into this API.
- *Recon:* whether a character is one mesh or parts; whether outfits are worn over a body or replace sections of it; the model build function; whether the resource cache is keyed by path; whether distant actors use the same model, a LOD chain or a crowd stand-in; whether cutscenes use the same actor instance.
- *Issues:* extends #23.

**10. Skeleton access, extra bones and bone offsets (#76).** This comes before morphs, because shaping a body with bones is cheap and every skinned outfit follows it without extra data.
- Read bone names and transforms. Native plugins get raw pointers, and Lua gets a read API.
- **Bone offsets:** per-bone scale, translation and rotation keyed by mod and composed by the core.
- **Extra bones:** a mod declares additional bones in data (`<mod_id>:<bone>`, parent, rest transform). FableExt merges all declarations into the runtime skeleton, so nobody has to replace the skeleton file and two frameworks can both add bones. A mesh skinned to a bone nobody declares is a `fablex check` error.
- *Recon:* the skeleton layout, whether bones can be added at runtime, and the point in the frame where the final pose is written.

**11. Skinned attachments and named slots (#75).** Attach an extra skinned mesh to an actor's skeleton. Mods name and register their own attachment slots (`<mod_id>:<slot>`), so there is no fixed set of numbers to share. Show and hide rules use the shared conditions and equipment tags ("hidden when an item tagged as covering the torso is worn"). This covers capes, prosthetics, tails, hair add-ons and body-part add-ons.
- *Recon:* how equipment meshes bind to the body skeleton.

### Tier C: after the per-actor basics work

**12. Morph channels and outfit fitting (#74). Built (mock).** Named morph channels on an actor. Each mod writes its own key per channel and FableExt sums and clamps them, so a body mod, a muscle mod and a weight mod can work together.
- **Outfit fitting has a hard limit.** An outfit follows a morph only if the outfit mesh carries the same morph targets, and the game's own outfits won't carry targets that a mod invents. There are three ways around this. The best is to shape the body through bone offsets (item 10), which every outfit follows. Next, outfits can ship matching targets and declare the family they fit (item 4). The third, which is only research for now, is to transfer body deltas to nearby outfit vertices at load time with a disk cache.
- Changes are batched per actor and applied from a queue with a per-frame budget, off the main thread where the engine allows, with results cached by (mesh, value set).
- *Built (mock):* `fablex.morphs` with per-mod keys, saved per actor. See [Smooth body morphing](/cookbook/smooth-body-morphing/). The in-game effect waits for the `morphs.apply` capability. Outfit fitting and the apply queue are not built.
- *Earlier code:* `get_morph_weight` / `set_morph_weight` in the parked character domain store one value per morph, without per-mod keys.
- *Recon:* whether `.modelbin` has blend shapes, whether they are applied on the CPU or GPU, how the character creator drives them, whether the game changes the hero's shape itself, and whether clothing shares them.
- *Issues:* #25.

**13. Per-actor material overrides and overlay layers (#73).** Swap a material or texture set on one actor (skin tone), and add overlay layers (tattoos, scars, dirt). Layers are allocated on demand and keyed by mod, with explicit ordering and no fixed number.
- *Current code:* `WardrobeItem.material_vpath` hints at it. Nothing works per actor yet.
- *Recon:* material binding in `.modelbin` / `.materialbin`, and whether the engine supports decal or overlay layers on skin.

**14. Pose callback and collision shapes (#77).** See [Baseline support for physics and collision](#baseline-support-for-physics-and-collision).

### Tier D: the least certain part

These depend on engine systems that nobody outside the studio has seen. If the game picks animations by motion matching instead of a clip state machine, item 15 will look completely different. Until FableExt covers them, a native plugin can still reach the engine through the address library.

**15. Animation registry, replacement and multi-actor sets (#26).** Register new animations at runtime and replace existing ones through the shared conditions, with namespaced IDs, explicit priority, reported ties and no generation step. Add `fablex.animations.play(actor, id)` and animation events (annotations) on the event bus.
- **Multi-actor animation sets** are a neutral data format in FableExt: roles, stages, per-role clips, offsets, timing and free-form author tags. Any framework can list and play any installed set, so an author publishes an animation pack once for all frameworks.
- *Recon:* the animation format, graph or state machine, and where clips are chosen.

**16. Actor control leases (#78). Built (mock).** These are the pieces that scene frameworks, emote mods and photo modes all need, each as a lease (design rule 5): pause an actor's AI and the world's reactions to it, align two or more actors to a point with scale taken into account, start a multi-actor set in sync, move or take over the camera, capture input (the UI domain already has `InputCaptureState`), hide the HUD, set a facial expression, play a sound at an actor, and hide and restore equipment.
- Hiding equipment only changes what is drawn. The inventory stays as it is, so a crash in the middle of a lease can't lose an item.
- A second mod asking for a leased actor gets a refusal that names the holder.
- Leases are never saved. Loading a save starts with none.
- *Built (mock):* `fablex.leases` (capability `core.leases`) with the kinds `actor_control`, `camera`, `input`, `time_scale`, `ai_pause` and `equipment_hide`. Alignment, multi-actor sets, expressions and sound are not built. See [Actor control leases](/reference/leases/).
- *Recon:* AI pause, the reaction and witness system, teleport and align functions, camera control, facial animation.

## Content rating and child characters

**Content rating.** `manifest.json` gains an optional `content_rating` (`"general"` by default, or `"mature"`). It is for information only. Mod managers receive it, so a collection or profile can show which mods are mature-rated, and `fablex check` shows it. How a mod page must be tagged is still decided by the host's own adult tag.

**Child characters.** Fable lets the player have children, so child actors exist in this game. FableExt does not restrict what a mod may do to them. It is neutral tooling, like the script extenders for other games, and it can't see what a mesh, texture or animation depicts. Mod authors are responsible, and the host's rules apply. They are summarized in [Rules for mods built on these hooks](#rules-for-mods-built-on-these-hooks).

FableExt gives authors what they need to meet those rules:

- **Age class is a read-only actor fact** (item 8) and a built-in tag (item 3), so a framework can check it in one line of a rule, or before an API call. The class is `unknown` until the game's age field is mapped, so match on `core:age.adult` and treat unknown as excluded. If you only exclude `core:age.child`, every unknown actor gets through.
- **The shared exclusion list** (item 3) lets a player or a framework keep any actor, template or tag out of every registry.
- **Framework authors should include only adult-class actors by default** in anything that is not suitable for children (a positive match on `core:age.adult`, with unknown treated as excluded), and say so in their own documentation.

## Baseline support for physics and collision

Soft-body and collision mods are among the most demanding native plugins for characters, and newer ones also resolve contact between two actors' bodies. FableExt does not simulate anything. It provides the neutral pieces that every such plugin otherwise has to build for itself, in ways that don't work together. The same pieces serve cloth against a body, hair against shoulders, a cape against a mount, a hand resting on a table, a hug or a grapple.

1. **Collision shapes as data.** A body package, attachment or outfit declares spheres and capsules bound to bones (`<mod_id>:<shape>`, bone, radius, length, offset, tags). FableExt merges them into one shape set per actor, and every physics plugin reads the same set. A body author describes the body once, and any solver can use it.
2. **One batched pose callback.** Once per frame, after the animation pose and before skinning, a registered native plugin receives all of its registered actors together: bone arrays, shape sets, a fixed time step, and a reset flag for any actor that was teleported, loaded or had its model rebuilt. Getting them together makes contact between two actors possible and lets the plugin use its own threads. If the engine animates actors on worker threads, FableExt gathers the poses and calls once at the join point.
3. **Bone claims.** A plugin claims the bones it drives. If two plugins claim one bone, the conflict is reported with both mods' names. The order within a frame is fixed: animation, then FableExt's bone offsets, then pose callbacks in declared order, then skinning.
4. **Outputs.** A plugin may write bone transforms it has claimed, including extra bones (item 10), and may write morph channel values under its own key (item 12) so a contact can drive a shape change on engines where bones are not enough.
5. **Budget.** Native code cannot be interrupted, so FableExt can only measure how long a call took. A plugin that runs over is reported, then called for fewer actors (nearest first), then skipped for a number of frames. FableExt passes distance and on-screen state, and applies a configurable cap on simulated actors.
6. **Queries.** Ground height and a simple ray or sphere test against the world, if recon finds the engine functions.

This is for native plugins only. Lua is too slow for it and may not run on the right thread. SEH isolation applies as for any native hook.

- *Recon:* the animation update and skinning functions, threading, whether the engine ships cloth or secondary physics (if it does, also expose its per-bone parameters as data), and world collision queries.

## Authoring tools come first

Nobody can use the mesh work above until an author can produce a skinned `.modelbin` that the game accepts, and read the game's skeleton to skin against. The runtime could be finished before the first body mod is possible. An exporter, or documented support in an existing community tool, should be tracked as its own issue beside this epic. Authors must also ship their own meshes or deltas, not copies of game assets.

## What is already in place

| Piece | Where | Role in this plan |
| :--- | :--- | :--- |
| Whole-file asset overrides | `VfsOverrideTable`, `fablex-scene/src/vfs.rs` | Global body and outfit replacement; fallback for everything above |
| Exclusive paths and conflict codes | `exclusive_paths`, `FX-E209` | Model for registry conflict reporting |
| Event bus | `fablex-script/src/events.rs`, `fablex.events` | Carries actor and animation events |
| Co-saves | `fablex-sdk/src/cosave.rs` | Base for per-actor save data |
| Parked character domain | `FableCharacterBridge` | Starting shape for bodies, morphs and slots |
| Address library and hooks | `fablex-addrlib` | Every engine function above becomes an ID entry |
| Lua frame budget | `[lua] frame_budget_ms` | Model for the event and apply-queue budgets |

## Rules for mods built on these hooks

FableExt's own Nexus page, docs, examples, test assets and issue tracker stay suitable for a general audience. Mods that use these hooks for mature content are welcome as separate mods and must follow the host's rules. If you publish an API-only framework that is mainly for adult mods, say what it is meant for in its description, and set `content_rating` to `mature` if the framework itself ships mature content. On Nexus Mods, as of December 2026:

- **Publish on your own page and tag it.** Content that is not suitable for all audiences must be tagged as adult. Moderators can add locked adult categories. Since August 2025, UK users must verify their age to see adult-tagged mods and collections that contain them, and EU users will follow as local law requires ([announcement](https://www.nexusmods.com/news/15346), [policy](https://www.nexusmods.com/news/15319)).
- **A mature mod can require FableExt.** It lists FableExt as a requirement. FableExt's page, docs and examples do not link to, bundle, or show mature mods.
- **No links to content the host would not accept.** Nexus does not allow linking to files hosted elsewhere because they could not be hosted on Nexus. FableExt's page and docs carry no such links, and a mod page on Nexus must not either.
- **Images.** Nudity, very revealing outfits or sexual implication are not allowed in the regular image share or on non-adult pages. Such images go on the adult-tagged mod page or the supporter image share, and videos with adult content are not allowed at all ([file submission guidelines](https://help.nexusmods.com/article/28-file-submission-guidelines)). Do not attach such screenshots to FableExt GitHub issues. Describe the problem in text, and attach crash bundles and logs as usual.
- **Child and childlike characters.** Host rules forbid sexual features, removable clothing, romance and sexual functions for any character that is a child, or an adult whose body looks like a child's. FableExt does not enforce this, and authors are responsible. It exposes each actor's age class so a mod can exclude child actors (see [Content rating and child characters](#content-rating-and-child-characters)).

## Open questions for Early Access

Recon for this plan joins the [Day-1 recon triage playbook](/architecture/day1-recon-playbook/):

1. Is a character one mesh or several parts? Are outfits worn over a body, or do they replace sections of it?
2. Is the model resource cache keyed by path, and can a per-actor path be substituted at model build?
3. Do actors have a persistent ID, including actors generated at runtime, and a class or age field? Which templates are children?
4. What is the skeleton layout, can bones be added at runtime, and where in the frame is the final pose written?
5. Does `.modelbin` carry blend shapes, are they applied on the CPU or GPU, and does clothing share the body's? Does the game reshape the hero itself?
6. Does the engine ship cloth or secondary physics, and on which threads does animation run?
7. How are animations stored and selected: clips and a state machine, or motion matching?
8. Do distant actors and cutscenes use the same actor model, or stand-ins?
9. Can the world's reactions to an actor be paused along with its AI?
