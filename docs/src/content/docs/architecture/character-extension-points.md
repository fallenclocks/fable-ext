---
title: Character Extension Points
description: The content-neutral hooks and registries FableExt provides so body, morph, animation, physics and scene frameworks can be built on top of it without forking or patching the core.
---

:::caution[Proposal: not built yet]
This page is the plan for epic #82, "Character extension points". Most of what it describes does not exist yet, and every engine-facing detail must be confirmed on the real game during Early Access. Names and signatures will change.
:::

FableExt is a dependency, not a content mod. Large character mod ecosystems in other games are layered: a script extender and address library at the bottom, then shared frameworks (body selection, body morphs, animation replacement, physics, scenes), then thousands of content mods that require those frameworks. FableExt aims to be the bottom layer, and to give the framework layer every hook it needs so no framework has to patch the game or FableExt itself.

Everything here is **content-neutral**. The core ships no bodies, animations or scenes, and its APIs are named for what they do (`bodies`, `morphs`, `attachments`, `animations`), never for what a mod might use them for. The same hooks serve a muscle-definition body, an armor-fitting mod, a dance mod, a photo mode, a pregnancy or ageing overhaul, and mature-rated mods published on their own pages.

## What the framework layer needs

The table maps each kind of framework in established modding ecosystems to the generic hooks it depends on.

| Framework role | Example in other ecosystems | Hooks it needs from the core |
| :--- | :--- | :--- |
| Runtime body selection | OBody NG: picks a body preset per NPC at runtime from JSON distribution rules, no rebuild | Body registry, per-actor assignment, distribution rules, actor events, per-actor save data |
| Body shape and morphs | RaceMenu body morphs: named morph keys per actor, summed from several mods | Morph channels with per-mod keys, outfit fitting |
| Extra skinned parts | Add-on skinned meshes shown or hidden per actor and per outfit | Skinned attachments, equipment events |
| Skin and overlays | Texture sets per actor, tattoo and overlay layers | Per-actor material and texture overrides |
| Animation replacement | Open Animation Replacer: data-driven conditions choose replacement animations, no generation step | Animation registry, condition engine, play API, animation events |
| Secondary physics | Per-bone spring physics run after animation, before skinning | Skeleton access, a post-animation bone callback |
| Scene frameworks | Frameworks that pause AI, align actors, play paired animations and move the camera | Actor control lock, alignment, paired playback, camera, input capture, equipment strip and restore |
| Everything above | Frameworks exposing their own API to content mods | Versioned interop registry, conflict reporting |

## Recommended extension points, in priority order

Priority follows dependency order: a later item builds on the ones above it. "Recon" means the engine side can only be confirmed on the real game, from Early Access on 18 February 2027.

### P0: needed at launch

**1. Actor identity and lifecycle events (#70).** A stable, save-persistent actor ID (not just the per-session `EntityHandle`), and events on the existing bus: `actor.loaded`, `actor.unloaded`, `actor.spawned`, `actor.equipment_changed`, `actor.appearance_changed`, `actor.died`. Read-only actor facts that rules match on: base template ID, sex or body type, species, faction, and an age class.
- *Current code:* `EntityHandle` in `fablex-bridge-api/src/types.rs` (player is `1`), event bus in `fablex-script/src/events.rs`, lifecycle hooks `on_world_ready` / `on_tick`.
- *Recon:* the actor class, its load and unload functions, the equipment change function, and where persistent IDs live. All become address-library entries.

**2. Per-actor save data (#71).** Extend co-saves so a mod can store data keyed by `(mod_id, persistent actor ID, slug)` and have it dropped when the actor is deleted. Body selection, morph values and scene state all need this.
- *Current code:* `CoSaveStore` (`fablex-sdk/src/cosave.rs`), `fablex.cosave.{get,set,delete}`. Only the actor key and cleanup are new; this can be built and tested now.

**3. Body registry and per-actor assignment (#72).** Mods register named body packages (`<mod_id>:<name>`: mesh, materials, optional morph defaults) in data files. FableExt builds the registry once at boot, loads mesh data lazily, and applies the chosen package to one actor through a hook on the actor's model setup, not through a global path redirect. Assignment comes from data-driven distribution rules (by template ID, body type, species, faction, weighted random) or from the API (`fablex.bodies.assign(actor, id)`), and the result is stored per actor so it survives save and load.
- One mod at a time may claim the role of **assignment provider** for an actor set; a second claim on the same set is a reported conflict, not a silent overwrite.
- *Current code:* whole-file replacement already works through the VFS (`VfsOverrideTable`, `exclusive_paths`, `FX-E209`) and stays as the simple path for "replace everyone's body". The parked character domain (`FableCharacterBridge::set_slot_mesh_override` in `fablex-bridge-api/src/domains.rs`) is the closest existing shape and should graduate into this API. The scale notes from the VFS work apply: string IDs, one bulk build at boot, lazy data.
- *Recon:* whether character models are one mesh or segmented by body part, the model setup function to hook, and whether `.modelbin` references materials by path.
- *Issues:* extends #23.

### P1: launch week or first post-launch release

**4. Per-actor material and texture overrides (#73).** Swap a material or texture set on one actor (skin tone, overlays, tattoos), layered by priority, without replacing the file for everyone.
- *Current code:* `WardrobeItem.material_vpath` hints at it; nothing per actor exists.
- *Recon:* material binding in `.modelbin` / `.materialbin`, and whether the engine supports decal or overlay layers on skin.

**5. Morph channels and outfit fitting (#74).** Named morph channels on an actor. Each mod writes its own key per channel and the core sums them, so a body mod, a muscle mod and a weight mod compose instead of fighting. Clothing that carries the same morph targets follows the body automatically, which is how outfits fit with no rebuild step.
- *Current code:* `get_morph_weight` / `set_morph_weight` in the parked character domain store one value per morph; they need per-mod keys.
- *Recon:* whether `.modelbin` has blend shapes, how the character creator drives them, and whether clothing shares them.
- *Issues:* #25.

**6. Skinned attachments (#75).** Attach an extra skinned mesh to an actor's skeleton, with show or hide rules tied to equipment slots ("hidden when the torso slot is covered"). Generic enough for capes, prosthetics, tails, hair add-ons and anatomy add-ons alike.
- *Recon:* how equipment meshes bind to the body skeleton.

**7. Skeleton access (#76).** Read bone names and transforms; set per-bone scale, translation and rotation offsets keyed by mod, composed the same way as morphs. Native plugins get raw pointers; Lua gets a read API and offset setters.
- *Recon:* the skeleton layout and the point in the frame where the final pose is written.

**8. Post-animation bone callback (physics hook) (#77).** A native-only callback that runs once per frame per registered actor, after the animation pose and before skinning, with the bone array. Physics plugins run spring or cloth simulation there. If the engine has its own cloth or jiggle system, also expose its per-bone parameters as data.
- *Constraints:* native only (Lua is too slow and off-thread), a strict time budget like the Lua frame budget, and SEH isolation as for any native hook.
- *Recon:* the animation update and skinning functions, threading, and whether the engine ships cloth physics.

**9. Animation registry and replacement conditions (#26).** Register new animations at runtime and replace existing ones by condition, from data files: conditions on actor facts, equipment, state, random weight, with priority ordering and no generation step. Add `fablex.animations.play(actor, id)` and animation events (annotations) on the event bus.
- *Recon:* the animation format, graph or state machine, and where clips are chosen.
- *Issues:* #26.

**10. Actor control primitives (#78).** The generic pieces scene frameworks, emote mods and photo modes all share: lock and restore an actor's AI, align two or more actors to a point, start paired animations in sync, move or take over the camera, capture input (the UI domain already has `InputCaptureState`), and strip and restore equipment.
- *Recon:* AI pause, teleport and align functions, camera control.

### Cross-cutting, alongside P0 and P1

**11. Versioned interop registry (#79).** Let a framework publish its own API for other mods: `fablex.interop.provide(name, version, table)` in Lua and a `query_interface(name, min_version)` call in the C ABI, modelled on `query_domain`. Content mods then depend on the framework through the manifest (`dependencies`), and FableExt checks versions at boot. Without this, frameworks invent private side channels.
- *Current code:* the event bus covers notifications but not calls; `FablexHostApi::query_domain` is the pattern to copy. Can be built now.

**12. Registry conflict reporting (#80).** Every registry above (bodies, materials, morph providers, attachments, animations, assignment providers) reports overlaps the same way the VFS does: a diagnostic code, shown in `fablex check`, the crash bundle, and MO2 or Vortex.
- *Current code:* `fablex-scene/src/diagnostics.rs`, `FX-E209` / `FX-E407`.

**13. Content rating and the age-class guard (#81).** Add an optional `content_rating` field to `manifest.json` (`"general"` by default, or `"mature"`). FableExt uses it for two things only:
- It is passed to mod managers, so a collection or profile can see which mods are mature-rated.
- If the game has child actors, a mature-rated mod's body, attachment, morph and animation assignments to an actor whose age class is child are refused with an error code and logged. This keeps the core from being the mechanism that breaks host rules on child characters, whatever a mod declares elsewhere.
- *Recon:* whether actors carry an age class and where.

## What is already in place

| Piece | Where | Role in this plan |
| :--- | :--- | :--- |
| Whole-file asset overrides | `VfsOverrideTable`, `fablex-scene/src/vfs.rs` | Global body and outfit replacement; fallback for everything above |
| Exclusive paths and conflict codes | `exclusive_paths`, `FX-E209` | Model for registry conflict reporting |
| Event bus | `fablex-script/src/events.rs`, `fablex.events` | Carries actor and animation events |
| Co-saves | `fablex-sdk/src/cosave.rs` | Base for per-actor save data |
| Parked character domain | `FableCharacterBridge` | Starting shape for bodies, morphs and slots |
| Address library and hooks | `fablex-addrlib` | Every engine function above becomes an ID entry |
| Lua frame budget | `[lua] frame_budget_ms` | Same budget model for the physics callback |

## Rules for mods built on these hooks

FableExt's own Nexus page, docs, examples, test assets and issue tracker stay general-audience. Mods that use these hooks for mature content are welcome as separate mods and must follow the host's rules. On Nexus Mods, as of December 2026:

- **Publish on your own page and tag it.** Content that is not suitable for all audiences must be tagged as adult. Moderators can add locked adult categories. Since August 2025, UK users must verify their age to see adult-tagged mods and collections that contain them, and EU users will follow as local law requires ([announcement](https://www.nexusmods.com/news/15346), [policy](https://www.nexusmods.com/news/15319)).
- **Requiring FableExt is fine; the reverse is not.** A mature mod lists FableExt as a requirement. FableExt's page, docs and examples do not link to, bundle, or show mature mods.
- **Images.** Nudity, very revealing outfits or sexual implication are not allowed in the regular image share or on non-adult pages; such images go on the adult-tagged mod page or the supporter image share ([file submission guidelines](https://help.nexusmods.com/article/28-file-submission-guidelines)). Do not attach such screenshots to FableExt GitHub issues; describe the problem in text, and attach crash bundles and logs as usual.
- **Child and childlike characters.** Host rules forbid sexual features, more revealing clothing, romance and sexual functions for any character that is, or looks like, a child. FableExt's age-class guard (item 13) enforces the part it can see; authors remain responsible for the rest.

## Open questions for Early Access

Recon for this plan joins the [Day-1 Recon Triage Playbook](/architecture/day1-recon-playbook/):

1. Is a character one mesh or several parts, and how are equipment meshes skinned to it?
2. Does `.modelbin` carry blend shapes, and does clothing share the body's?
3. What is the skeleton layout, and where in the frame is the final pose written?
4. Does the engine ship cloth or secondary physics, and on which thread does animation run?
5. How are animations stored and selected?
6. Do actors have a persistent ID and an age class?
