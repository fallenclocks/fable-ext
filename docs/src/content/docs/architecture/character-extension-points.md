---
title: Character Extension Points
description: The content-neutral hooks and registries FableExt provides so body, morph, animation, physics and scene frameworks can be built on top of it without forking or patching the core.
---

:::caution[Proposal: not built yet]
This page is the plan for epic #82, "Character extension points". Most of what it describes does not exist yet, and every engine-facing detail must be confirmed on the real game during Early Access. Names and signatures will change.
:::

FableExt is a dependency, not a content mod. Large character mod ecosystems in other games are layered: a script extender and address library at the bottom, then shared frameworks (body selection, body morphs, animation replacement, physics, scenes), then thousands of content mods that require those frameworks. FableExt aims to be the bottom layer, and to give the framework layer every hook it needs so no framework has to patch the game or FableExt itself.

Everything here is **content-neutral**. The core ships no bodies, animations or scenes, and its APIs are named for what they do (`bodies`, `morphs`, `attachments`, `animations`), never for what a mod might use them for. The same hooks serve a muscle-definition body, an armor-fitting mod, a dance mod, a photo mode, a pregnancy or ageing overhaul, and mature-rated mods published on their own pages.

## Design rules

These rules apply to every extension point below. Most of them exist because another ecosystem learned them the hard way; see [Lessons from other ecosystems](#lessons-from-other-ecosystems).

1. **Overlays only.** Every character change is applied at runtime on top of the game's own state. Nothing a mod sets is written into the game's save, only into the co-save. Removing a mod, or FableExt itself, returns every actor to vanilla.
2. **The core owns shared state.** Body choice, morph values, bone offsets, material layers, attachments and control locks are stored by the core, keyed by mod, and composed by the core. Mods never write the game's objects directly for these, so two mods cannot overwrite each other without the core knowing.
3. **The core reapplies.** The game rebuilds an actor's model when it streams in or changes equipment. The core reapplies its own registries after every rebuild. A mod sets a value once and never needs a reapply loop.
4. **Rules are data, evaluated natively.** Distribution, visibility and animation rules are data files read once at boot and evaluated in native code when an actor loads. Script callbacks are for exceptions, not for touching every actor. No Lua runs inside an asset, model or animation hook.
5. **Control is leased.** Anything that takes an actor over (AI lock, hidden equipment, camera, input) is a lease owned by one mod. The core releases it when the mod asks, when the mod is quarantined or unloaded, and when a save is loaded.
6. **Protected actors are guarded by the core.** On child-class actors, ordinary appearance changes from general-rated mods are allowed, a fixed set of sensitive capabilities is refused for every mod, and mature-rated mods are refused entirely. See [Protected actors](#protected-actors).
7. **Capabilities, not versions.** Engine-side pieces will arrive one at a time after Early Access. Each one is a named capability (`fablex.has("bodies.assign")`), so a framework can ship early and switch features on as they land.
8. **Every result is explainable.** For any actor, the core can list which mod and which rule chose its body, morphs, attachments, animations and locks.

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

Each row is a problem that established character mod ecosystems still live with, and the decision here that is meant to stop it from appearing.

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
| "Why does this NPC look like this?" has no answer | No record of which mod did what | Design rule 8: `actor explain` in the console and crash bundle (item 5) |
| Every mod ships its own NPC exclusion list | No shared one | One shared exclusion list every registry honors (item 3) |
| Child-safety checks done by each mod, by matching names | No core-level guard | Design rule 6: engine-derived class, enforced once, in the core, by capability |

## Recommended extension points, in priority order

Order follows two things: what can be built before the game is out, and what later items depend on. "Recon" means the engine side can only be confirmed on the real game, from Early Access on 18 February 2027.

Launch day is five days after first access to the game. The realistic launch set is tier A plus whole-file replacement (#23). Per-actor features follow as recon lands, each behind its capability flag. Nothing in tiers B to D should be promised for launch.

### Tier A: build now, against the mock

**1. Versioned interop registry and capability flags (#79).** Let a framework publish its own API for other mods, and let any mod ask what the core supports on this game build.
- Lua VMs are isolated per mod, and only JSON crosses between them. So `fablex.interop.provide(name, version, handlers)` registers named handlers, and `fablex.interop.call(name, method, args)` is a call with JSON arguments and a JSON result that runs in the provider's VM and counts against the provider's budget. It is not a shared table. Calls to a quarantined or missing provider return an error. Nested calls share the event bus depth limit.
- Native plugins use `query_interface(name, min_version)` in the C ABI, modelled on `query_domain`, and can serve Lua callers through the same registry.
- Interface names are `<provider mod_id>/<name>`, so two mods cannot claim the same name. Content mods depend on the framework through the manifest (`dependencies`), and FableExt checks versions at boot.
- `fablex.has(capability)` reports which engine-side pieces are live.
- *Current code:* the event bus covers notifications but not calls; `FablexHostApi::query_domain` is the pattern to copy.

**2. Per-actor save data (#71).** Extend co-saves so a mod can store data keyed by `(mod_id, persistent actor ID, slug)`. Body selection, morph values and attachments all need this.
- Cleanup does not depend on catching actor deletion: at save time the core drops entries for actors the save no longer contains. Entries for a mod that is not installed are kept but never applied, and are removed after a configurable number of saves.
- A per-mod size limit per actor, reported in `fablex check`.
- *Current code:* `CoSaveStore` (`fablex-sdk/src/cosave.rs`), `fablex.cosave.{get,set,delete}`. Only the actor key and cleanup are new.

**3. Tags, the shared condition engine and the exclusion list (new issue).** One vocabulary and one rule evaluator, used by body distribution, attachment visibility, material rules and animation replacement, so each framework does not invent its own.
- **Tags** are namespaced strings (`<mod_id>:<tag>`) that data files attach to actor templates, equipment items, body packages and animations. The core supplies a small set of facts as built-in tags (body type, species, faction, equipment slot covered). The core defines no content vocabulary.
- **Conditions** are a data format over actor facts, tags, equipment, state and weighted random choice, with explicit priority. Native plugins can register extra condition types.
- **Exclusion list.** One user-editable file, and a settings-menu page, lists actors, templates or tags that no registry may touch. Every registry honors it.
- Rule results are computed when an actor loads and cached per actor.

**4. Body registry: data side (#72).** Mods register named body packages (`<mod_id>:<name>`: mesh, materials, optional shape defaults) in data files. FableExt builds the registry once at boot and loads mesh data lazily.
- A package declares a **family**: the mesh topology, UV layout and bone set it shares with other packages. Outfits, skins and attachments declare which families they `fit`. The core never pairs an outfit or skin with a family it does not fit; it falls back to the vanilla body for that actor and reports it.
- `fablex check` verifies that every file, bone and family a package refers to exists, so a missing piece is a diagnostic at install time and not a crash or a broken texture in game.
- The engine side is item 9 in tier B.

**5. Conflict reporting and `actor explain` (#80).** Every registry reports overlaps the same way the VFS does: a diagnostic code, shown in `fablex check`, the crash bundle, and MO2 or Vortex. The console command `actor explain <actor>` lists, for one actor, the body, shape values, attachments, material layers, animations, bone claims and leases in effect, each with the mod and rule that set it.
- *Current code:* `fablex-scene/src/diagnostics.rs`, `FX-E209` / `FX-E407`.

**6. Content rating and the protected-actor guard, mock side (#81).** See [Protected actors](#protected-actors). The guard is part of the first per-actor write API that ships, not a later addition.

**7. Actor events, bus side (#70).** Events on the existing bus: `actor.model_ready` (fires after every model build or rebuild, the point where appearance can be changed), `actor.unloaded`, `actor.spawned`, `actor.equipment_changed`, `actor.appearance_changed`, `actor.died`.
- Subscriptions take a filter (tags or templates) that the core checks natively before any payload is built, because a town can stream in hundreds of actors and the bus serializes JSON per subscriber. Payloads carry IDs only.
- Handles are generation-checked. A write to an actor that is not loaded is stored and applied at its next `actor.model_ready`.

### Tier B: first engine work after recon

**8. Actor identity and facts (#70).** A stable, save-persistent actor ID (not just the per-session `EntityHandle`), and read-only facts: base template ID, body type, species, faction, and the actor class used by the guard. Actors the game generates at runtime may have no stable ID of their own; the core then issues one and stores the mapping in the co-save.
- *Current code:* `EntityHandle` in `fablex-bridge-api/src/types.rs` (player is `1`), lifecycle hooks `on_world_ready` / `on_tick`.
- *Recon:* the actor class, its load and unload functions, the model build function, the equipment change function, and where persistent IDs live. All become address-library entries.

**9. Per-actor body assignment (#72).** Apply a registered body package to one actor.
- A byte-level file redirect cannot do this: engines cache a loaded model by its path, so every actor asking for the same path shares the first variant served. Each package is therefore mounted under its own virtual path, and the hook rewrites which path an actor's model build asks for. The choice is read from a lock-free per-actor cache; the hook never evaluates rules or runs Lua.
- Resolution is per actor, in this order: the user's exclusion list, an explicit assignment (`fablex.bodies.assign(actor, id)` or a user choice), the most specific matching rule, then rule priority, then load order. An overlap between two distribution mods is reported as a warning that names the winner. It is not an error, and neither mod is disabled. A mod may still declare an exclusive claim if it cannot work alongside another.
- A stored assignment whose package is no longer installed falls back to vanilla and is reported.
- Distribution draws from a bounded pool of variants per area (configurable), because every distinct body is a separate mesh in memory and breaks batching.
- *Current code:* whole-file replacement through the VFS (`VfsOverrideTable`, `exclusive_paths`, `FX-E209`) stays as the simple path for "replace everyone's body". The parked character domain (`FableCharacterBridge::set_slot_mesh_override`) is the closest existing shape and should graduate into this API.
- *Recon:* whether a character is one mesh or parts; whether outfits are worn over a body or replace sections of it; the model build function; whether the resource cache is keyed by path; whether distant actors use the same model, a LOD chain or a crowd stand-in; whether cutscenes use the same actor instance.
- *Issues:* extends #23.

**10. Skeleton access, extra bones and bone offsets (#76).** This comes before morphs: shape driven by bones is cheap, and every skinned outfit follows it with no extra data.
- Read bone names and transforms. Native plugins get raw pointers; Lua gets a read API.
- **Bone offsets:** per-bone scale, translation and rotation keyed by mod and composed by the core.
- **Extra bones:** a mod declares additional bones in data (`<mod_id>:<bone>`, parent, rest transform). The core merges all declarations into the runtime skeleton, so adding bones never means replacing the skeleton file, and two frameworks can both add bones. A mesh skinned to a bone nobody declares is a `fablex check` error.
- *Recon:* the skeleton layout, whether bones can be added at runtime, and the point in the frame where the final pose is written.

**11. Skinned attachments and named slots (#75).** Attach an extra skinned mesh to an actor's skeleton. Attachment slots are named and registered by mods (`<mod_id>:<slot>`), not drawn from a fixed numbered set. Show and hide rules use the shared conditions and equipment tags ("hidden when an item tagged as covering the torso is worn"). Generic enough for capes, prosthetics, tails, hair add-ons and body-part add-ons alike.
- *Recon:* how equipment meshes bind to the body skeleton.

### Tier C: after the per-actor basics work

**12. Morph channels and outfit fitting (#74).** Named morph channels on an actor. Each mod writes its own key per channel and the core sums and clamps them, so a body mod, a muscle mod and a weight mod compose instead of fighting.
- **Outfit fitting has a limit that must be stated plainly.** An outfit follows a morph only if the outfit mesh carries the same morph targets. The game's own outfits will not carry targets a mod invents. Three answers, in order of preference: shape through bone offsets (item 10), which every outfit follows; outfits that ship matching targets and declare the family they fit (item 4); and, as research only, transferring body deltas to nearby outfit vertices at load time with a disk cache.
- Changes are batched per actor and applied from a queue with a per-frame budget, off the main thread where the engine allows, with results cached by (mesh, value set).
- *Current code:* `get_morph_weight` / `set_morph_weight` in the parked character domain store one value per morph; they need per-mod keys.
- *Recon:* whether `.modelbin` has blend shapes, whether they are applied on the CPU or GPU, how the character creator drives them, whether the game changes the hero's shape itself, and whether clothing shares them.
- *Issues:* #25.

**13. Per-actor material overrides and overlay layers (#73).** Swap a material or texture set on one actor (skin tone), and add overlay layers (tattoos, scars, dirt) that are allocated on demand and keyed by mod, with explicit ordering. No fixed number of layers.
- *Current code:* `WardrobeItem.material_vpath` hints at it; nothing per actor exists.
- *Recon:* material binding in `.modelbin` / `.materialbin`, and whether the engine supports decal or overlay layers on skin.

**14. Pose callback and collision shapes (#77).** See [Baseline support for physics and collision](#baseline-support-for-physics-and-collision).

### Tier D: highest unknown

These depend on engine systems nobody outside the studio has seen. If the game picks animations by motion matching instead of a clip state machine, item 15 changes shape entirely. Until the core covers them, a native plugin can still reach the engine through the address library.

**15. Animation registry, replacement and multi-actor sets (#26).** Register new animations at runtime and replace existing ones through the shared conditions, with namespaced IDs, explicit priority, reported ties and no generation step. Add `fablex.animations.play(actor, id)` and animation events (annotations) on the event bus.
- **Multi-actor animation sets** are a neutral data format in the core: roles, stages, per-role clips, offsets, timing and free-form author tags. Any framework can list and play any installed set, so an animation pack is published once, not once per framework.
- *Recon:* the animation format, graph or state machine, and where clips are chosen.

**16. Actor control leases (#78).** The generic pieces scene frameworks, emote mods and photo modes all share, each as a lease (design rule 5): pause an actor's AI and the world's reactions to it, align two or more actors to a point with scale taken into account, start a multi-actor set in sync, move or take over the camera, capture input (the UI domain already has `InputCaptureState`), hide the HUD, set a facial expression, play a sound at an actor, and hide and restore equipment.
- Hiding equipment changes what is drawn, not the inventory. A crash in the middle of a lease cannot lose an item.
- A second mod asking for a leased actor gets a refusal that names the holder.
- Leases are never saved. Loading a save starts with none.
- *Recon:* AI pause, the reaction and witness system, teleport and align functions, camera control, facial animation.

## Protected actors

Fable lets the player have children, so child actors exist in this game and this section is not hypothetical. An actor whose class is child is a **protected actor**.

The guard is deliberately not a blanket ban. Better faces, hair, eyes, skin textures and outfits for children are an ordinary and popular kind of mod, and the core supports them. The guard splits changes into three groups by what the capability does, because the core can see which API is called but cannot see what a mesh or texture depicts.

| On a protected actor | From a general-rated mod | From a mature-rated mod |
| :--- | :--- | :--- |
| **Ordinary appearance and behaviour:** head, face, hair and eye meshes and morphs; material, texture and overlay changes; outfits; body packages made for the child class; attachments and bone offsets in the head region; single-actor animation replacement; AI and behaviour tweaks; per-actor save data | Allowed | Refused |
| **Always refused:** hiding or removing equipment; body-shape morphs, bone offsets and extra bones below the head; attachments outside the head region; body packages not made for the child class; control leases and multi-actor animation sets; the pose callback on any bone outside the head region | Refused | Refused |
| **Read-only facts and events** | Allowed | Allowed |

How it works:

- **Explicit targeting.** A rule never matches a protected actor unless the rule names the child class. A body package is assignable to a protected actor only if the package declares it was made for that class. A rule written for "all villagers" therefore cannot put an adult body or outfit on a child by accident.
- **Head region** means the head bone and its descendants, and the meshes skinned only to them. It covers faces, hair, eyes, hats and glasses, and hair physics.
- **Mature-rated mods are refused entirely** on protected actors, apart from reading facts and receiving events.
- **Ratings follow calls.** When a mod reaches the core through another mod's interop interface, the strictest rating in the call chain applies. A mature-rated mod cannot borrow a general-rated framework's standing.
- **The always-refused group does not depend on rating.** A rating is self-declared, so a mislabelled mod gets at most the ordinary group. That is why the capabilities hosts are strictest about are refused for everyone.
- **The class comes from the engine,** never from a mod: an age or class field on the actor, or failing that the template or skeleton the actor uses. If recon finds no such field, the address-library data carries a list of child templates.
- **Unknown class.** If an actor's class cannot be determined, it is treated as protected for the always-refused group and for mature-rated mods. Ordinary changes from general-rated mods still apply. If the class cannot be determined for any actor, the always-refused capabilities stay switched off for the whole game until the template list exists; that list blocks them, and nothing else.
- **Checked at apply time.** The check runs when a change is applied and again on every model rebuild and save load, not only when the assignment is made, so an actor whose class changes is covered and stored data is never applied wrongly.
- **One place.** The check lives in the core's apply path, under both the Lua and the C ABI entry points. It has its own diagnostic code and appears in `actor explain`.

What it cannot do, stated plainly:

- The core cannot judge content. A general-rated mod could ship an unsuitable texture or child body package through the ordinary group, exactly as it could with a whole-file override today. Host moderation covers that, and the mod author answers for it.
- A native plugin has full access to the process. The guard makes the supported APIs safe by default and keeps the core from being the mechanism; it cannot make a hostile mod impossible.
- Host rules also cover adult characters made to look like children, which no automatic check can see.

**Content rating.** `manifest.json` gains an optional `content_rating` (`"general"` by default, or `"mature"`). It is passed to mod managers so a collection or profile can see which mods are mature-rated, it is shown in `fablex check`, and it decides the middle column of the table above. The host's own adult tag remains the authority for what a mod page must be tagged as.

## Baseline support for physics and collision

Soft-body and collision mods are among the most demanding native plugins in any character ecosystem, and newer ones resolve contact between two actors' bodies, not just spring motion on one. The core does not simulate anything. It provides the neutral pieces every such plugin otherwise builds privately and incompatibly. The same pieces serve cloth against a body, hair against shoulders, a cape against a mount, a hand resting on a table, a hug or a grapple.

1. **Collision shapes as data.** A body package, attachment or outfit declares spheres and capsules bound to bones (`<mod_id>:<shape>`, bone, radius, length, offset, tags). The core merges them per actor into one shape set. Every physics plugin reads the same set, so a body author describes the body once and any solver can use it.
2. **One batched pose callback.** Once per frame, after the animation pose and before skinning, a registered native plugin receives all of its registered actors together: bone arrays, shape sets, a fixed time step, and a reset flag for any actor that was teleported, loaded or had its model rebuilt. Receiving actors together is what makes contact between two actors possible, and lets the plugin use its own threads. If the engine animates actors on worker threads, the core gathers the poses and calls once at the join point.
3. **Bone claims.** A plugin claims the bones it drives. Two claims on one bone is a reported conflict that names both mods. Order within a frame is fixed: animation, then core bone offsets, then pose callbacks in declared order, then skinning.
4. **Outputs.** A plugin may write bone transforms it has claimed, including extra bones (item 10), and may write morph channel values under its own key (item 12) so a contact can drive a shape change on engines where bones are not enough.
5. **Budget.** Native code cannot be interrupted, so the budget is measured, not enforced mid-call. A plugin that runs over is reported, then called on fewer actors (nearest first), then skipped for a number of frames. The core passes distance and on-screen state, and applies a configurable cap on simulated actors.
6. **Queries.** Ground height and a simple ray or sphere test against the world, if recon finds the engine functions.

Native only: Lua is too slow for this and may not run on the right thread. SEH isolation applies as for any native hook. For protected actors the callback receives head-region bones only (hair), and never the body.

- *Recon:* the animation update and skinning functions, threading, whether the engine ships cloth or secondary physics (if it does, also expose its per-bone parameters as data), and world collision queries.

## Authoring tools are the real first dependency

None of the mesh work above is usable until an author can produce a skinned `.modelbin` that the game accepts, and read the game's skeleton to skin against. The runtime can be finished before the first body mod is possible. An exporter, or documented support in an existing community tool, should be tracked as its own issue beside this epic. Authors must also ship their own meshes or deltas, not copies of game assets.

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

FableExt's own Nexus page, docs, examples, test assets and issue tracker stay general-audience. Mods that use these hooks for mature content are welcome as separate mods and must follow the host's rules. On Nexus Mods, as of December 2026:

- **Publish on your own page and tag it.** Content that is not suitable for all audiences must be tagged as adult. Moderators can add locked adult categories. Since August 2025, UK users must verify their age to see adult-tagged mods and collections that contain them, and EU users will follow as local law requires ([announcement](https://www.nexusmods.com/news/15346), [policy](https://www.nexusmods.com/news/15319)).
- **Requiring FableExt is fine; the reverse is not.** A mature mod lists FableExt as a requirement. FableExt's page, docs and examples do not link to, bundle, or show mature mods.
- **No links to content the host would not accept.** Nexus does not allow linking to files hosted elsewhere because they could not be hosted on Nexus. FableExt's page and docs carry no such links, and a mod page on Nexus must not either.
- **Images.** Nudity, very revealing outfits or sexual implication are not allowed in the regular image share or on non-adult pages; such images go on the adult-tagged mod page or the supporter image share, and videos with adult content are not allowed at all ([file submission guidelines](https://help.nexusmods.com/article/28-file-submission-guidelines)). Do not attach such screenshots to FableExt GitHub issues; describe the problem in text, and attach crash bundles and logs as usual.
- **Child and childlike characters.** Host rules forbid sexual features, removable clothing, romance and sexual functions for any character that is a child, or an adult whose body looks like a child's. FableExt's [protected-actor guard](#protected-actors) enforces the part it can see; authors remain responsible for the rest.

## Open questions for Early Access

Recon for this plan joins the [Day-1 Recon Triage Playbook](/architecture/day1-recon-playbook/):

1. Is a character one mesh or several parts? Are outfits worn over a body, or do they replace sections of it?
2. Is the model resource cache keyed by path, and can a per-actor path be substituted at model build?
3. Do actors have a persistent ID, including actors generated at runtime, and a class or age field? Which templates are children?
4. What is the skeleton layout, can bones be added at runtime, and where in the frame is the final pose written?
5. Does `.modelbin` carry blend shapes, are they applied on the CPU or GPU, and does clothing share the body's? Does the game reshape the hero itself?
6. Does the engine ship cloth or secondary physics, and on which threads does animation run?
7. How are animations stored and selected: clips and a state machine, or motion matching?
8. Do distant actors and cutscenes use the same actor model, or stand-ins?
9. Can the world's reactions to an actor be paused along with its AI?
