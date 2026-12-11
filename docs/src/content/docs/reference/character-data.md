---
title: Character data (tags, rules, body packages)
description: Shared character tags, conditions, the player's exclusion list, body families and packages, distribution rules, actor events with filters, and how to find out why an actor looks the way it does.
---

:::caution[Runs on the mock today]
Everything on this page works in `fablex check`, `fablex run` and the test suite against the mock game. On the real game, actor identity, actor events and per-actor body assignment each switch on behind a capability flag once Early Access recon maps them (`actors.identity`, `actors.enumerate`, `actors.events`, `bodies.assign`). Until then a body assignment is recorded in the co-save and reported as `"not_applied_yet"`; nothing is lost when the capability arrives. Check with `fablex.has("bodies.assign")`.
:::

This page is the data side of [Character Extension Points](/architecture/character-extension-points/) tier A: the files a mod ships in `character/`, the rules FableExt evaluates natively when an actor loads, and the Lua API on top. FableExt ships no bodies and no rules of its own. Names stay neutral: a body package is any replacement body mesh, whatever it is for.

## Files a mod ships

| File | Schema | What it holds |
| :--- | :--- | :--- |
| `character/tags.json` | [`character_tags.schema.json`](/schemas/character_tags.schema.json) | Tags the mod defines, and which templates, items, packages and animations carry them |
| `character/bodies.json` | [`character_bodies.schema.json`](/schemas/character_bodies.schema.json) | Body families, body packages, `fits` declarations and distribution rules |
| `character/morphs.json` | [`character_morphs.schema.json`](/schemas/character_morphs.schema.json) | Morph channels other mods can drive (see [Smooth body morphing](/cookbook/smooth-body-morphing/)) |

The player's own file is `FableExtMods/_user/character_exclusions.json` ([`character_exclusions.schema.json`](/schemas/character_exclusions.schema.json)). Mods never ship it.

All files are read once at boot. `fablex check` reads them the same way and reports the same `FX-?6xx` codes, so a broken file is caught before the game starts.

## IDs and namespaces

Tags, body families and body packages are named `<mod_id>:<name>`. The name uses lowercase letters, digits, `_`, `-` and `.`, up to 128 characters. A mod defines IDs only in its own namespace (`FX-E601` otherwise) but may refer to any other mod's IDs, so a content mod can attach a framework's tags or target its body family. Rule IDs are plain names, unique within the mod; their full ID is `<mod_id>:<rule id>`.

The `core:` namespace is reserved for built-in tags that the core derives from read-only actor facts:

| Built-in tag | Set when |
| :--- | :--- |
| `core:age.adult`, `core:age.child`, `core:age.unknown` | The actor's age class (a read-only engine fact) |
| `core:body.<body_type>` | The actor's base body type |
| `core:species.<species>` | The actor's species |
| `core:faction.<faction>` | The actor's faction |
| `core:covers.<slot>` | An equipped item occupies that slot |
| `core:player` | The actor is the player |

Age class is information only. FableExt does not block any rule on it. The class is `unknown` until the game's age field is mapped (and for any actor the game gives no class), so a mod that is not for children should match positively on the adult tag, `{"tag": "core:age.adult"}`, and treat `core:age.unknown` as excluded. Excluding only `core:age.child` lets every unknown actor through.

## Tags

```json
{
  "$schema": "https://fable-ext.dev/schemas/character_tags.schema.json",
  "define": [
    { "tag": "my_bodies:guards", "description": "Town guards of every faction" }
  ],
  "attach": [
    { "tags": ["my_bodies:guards"], "templates": ["guard", "guard_captain"] },
    { "tags": ["core:covers.torso"], "items": ["guard_armour"] }
  ]
}
```

Tags are interned at boot, so a tag test costs a few comparisons, not a string lookup. A tag that is attached but never defined by any mod is a warning (`FX-E602`, severity warning), as is a rule tag that nothing attaches.

## Conditions

A condition is a JSON object with exactly one key. Conditions nest.

| Condition | Matches when |
| :--- | :--- |
| `{"all": [c, ...]}` | Every child matches |
| `{"any": [c, ...]}` | At least one child matches |
| `{"not": c}` | The child does not match |
| `{"tag": "mod:tag"}` | The actor carries the tag (its template's tags plus the built-in ones) |
| `{"template": "id"}` or `{"template": ["a", "b"]}` | The actor's template is one of these |
| `{"fact": {"area": ["bowerstone"], "faction": "guards"}}` | Every listed fact has one of the listed values. Facts: `template`, `body_type`, `species`, `faction`, `age_class`, `area` |
| `{"wearing_tag": "mod:tag"}` | An equipped item carries the tag |
| `{"chance": 0.25}` | Stable per actor: the same actor, rule and save always give the same answer |
| `{"custom": {"type": "mod:name", "args": {...}}}` | A condition registered by a native mod returns true |

Rules are compiled to a flat program at boot and evaluated in native code when an actor's model is ready. No Lua runs during evaluation. Rules that only read template, tags and facts are evaluated once per load; only rules that read equipment (`wearing_tag` or `core:covers.*`) are evaluated again when equipment changes.

## Body families and packages

```json
{
  "$schema": "https://fable-ext.dev/schemas/character_bodies.schema.json",
  "families": [
    {
      "id": "my_bodies:standard",
      "bones": ["pelvis", "spine_01", "spine_02"],
      "uv_layout": "my_bodies_v1",
      "description": "Shared body family: outfits made for it fit every package in it"
    }
  ],
  "packages": [
    {
      "id": "my_bodies:athletic",
      "family": "my_bodies:standard",
      "mesh": "bodies/athletic/body.modelbin",
      "materials": ["bodies/athletic/skin.materialbin"],
      "lods": ["bodies/athletic/body_lod1.modelbin"],
      "shape_defaults": { "muscle": 0.6 }
    }
  ],
  "fits": [
    { "items": ["guard_armour"], "families": ["my_bodies:standard"] }
  ],
  "rules": [
    {
      "id": "guards",
      "priority": 10,
      "when": { "all": [ { "tag": "my_bodies:guards" }, { "not": { "tag": "core:player" } } ] },
      "pick": [ { "value": "my_bodies:athletic", "weight": 3 }, { "value": "my_bodies:soft" } ]
    }
  ]
}
```

- **Families** say which bones every package must skin to and which UV layout textures share. Outfit authors target a family, not one body, so one outfit fits every package in the family. A family's `age_class` is information only.
- **Packages** point at files inside the mod folder (outside `assets/`). Each package is served at its own virtual path, `FableExt/bodies/<mod_id>/<name>/<file>`, so two packages never collide. A missing file is `FX-E602`; a bad `.modelbin` header is `FX-E203`; a package whose mesh lacks a family bone is `FX-E603` (checked once the mesh tools can read the mesh).
- **Fits** say which outfits (by item ID or asset path) were made for which families. When an actor's chosen body is in a family that its outfit does not fit, the actor keeps the vanilla body and FableExt reports `FX-W604`, instead of showing a broken outfit.
- **Rules** pick a package per actor. The pick is stable: it is a hash of the persistent actor ID, the rule and the save's character seed, so it survives save and load without storing anything. Only explicit assignments (`fablex.bodies.assign`) are stored. A weighted `pick` is the only randomness in core. Preset pools and random body pools belong to framework mods built on these rules.

### Who wins

For each actor FableExt decides in this order:

1. **The exclusion list.** An actor, template or tag on the player's list keeps the vanilla body, whatever any mod says (`FX-I613`).
2. **Explicit assignments** from `fablex.bodies.assign`. An exclusive claim beats a normal one; otherwise the mod later in load order wins. A second mod's assignment against another mod's exclusive claim is refused with `FX-E611`.
3. **Rules**, in this order: higher `priority`, then the more specific condition (template beats tag beats fact beats match-all), then the mod later in load order, then the first rule in the file. A rule whose picked package is unknown, or whose area is at the variant cap, is skipped and the next rule gets a turn.
4. **Vanilla.** If the winning package was uninstalled, the actor falls back to vanilla with `FX-W612`.

Two rules from different mods that can match the same actors at the same priority and specificity are `FX-W610` (the later mod wins; `fablex check` names both). Two **exclusive** rules that overlap, or an exclusive rule that overlaps another mod's rule, are `FX-E611`.

### Reserved co-save keys

The `fablex.` prefix is reserved for per-actor co-save slugs that core writes on your behalf: `fablex.body` holds a mod's explicit body assignments and `fablex.morphs` its saved morph values. They live in the writing mod's own per-actor co-save and count toward its per-actor size limit. Do not use a slug that starts with `fablex.` for your own data.

### Variant cap

Every distinct body package in view costs memory. The host can cap the number of distinct packages per area; once the cap is reached, new actors reuse packages already in use instead of loading another one. There is no cap by default yet: the player-facing setting, and its default, will be chosen once package memory can be measured on the real game.

## The player's exclusion list

```json
{
  "$schema": "https://fable-ext.dev/schemas/character_exclusions.schema.json",
  "actors": [42],
  "templates": ["merchant_hero_ally"],
  "tags": ["core:player"]
}
```

One list for every character mod: body rules, explicit assignments and later registries (morphs, attachments, animations) all honour it. Mods can read it through actor facts but never write it.

## Lua API

```lua
-- Actors
local me = fablex.actors.player()                 -- facts table, or nil before the player exists
local facts = fablex.actors.get(me)               -- {handle, id, template, body_type, species, faction, age_class, area}
for actor in fablex.actors.loaded({ tags = { "my_bodies:guards" } }) do
  fablex.log.info("guard " .. actor.id)           -- each step gives the actor's facts
end

-- Tags
fablex.tags.has(actor, "core:age.adult")          -- true/false
fablex.tags.of(actor)                             -- list of tag names
fablex.tags.item("guard_armour")                  -- tags on an item
fablex.tags.defined()                             -- every defined tag with its mod and description

-- Bodies
fablex.bodies.list()                              -- every registered package
fablex.bodies.get(actor)                          -- {value, source, source_mod, rule_id, reason, code, losers}
local status, err = fablex.bodies.assign(actor, "my_bodies:athletic", { exclusive = false })
-- status: "applied", "pending" (actor not loaded; applied when its model is ready)
--         or "not_applied_yet" (the game build has no bodies.assign yet; stored and applied later)
-- on failure: nil, "FX-E602: ..." / "FX-I613: ..." / "FX-E611: ..."
fablex.bodies.clear(actor)                        -- drop this mod's assignment
```

An actor can be passed as a handle (integer), a persistent ID (string) or a table with `handle`, `id` or `persistent_id`, such as the facts that `player`, `get` and `loaded` return. Handles go stale when an actor unloads; persistent IDs do not. Writes to an actor that is not loaded are kept and replayed when its model is ready.

## Actor events

| Topic | When |
| :--- | :--- |
| `actor.spawned` | An actor enters the world |
| `actor.model_ready` | Its model is built (after spawn, streaming in, a model rebuild or a save load). Assignments are applied here |
| `actor.equipment_changed` | Equipment changed (coalesced to one per actor per frame) |
| `actor.appearance_changed` | FableExt changed its body |
| `actor.died` | The actor died |
| `actor.unloaded` | It left the world; its handle is now stale |

Payloads are IDs only: `{actor, id, template}`. Subscribe with a filter so the core can skip actors you do not care about without building a payload or entering Lua:

```lua
fablex.events.on("actor.model_ready", { templates = { "guard" }, tags_any = { "my_bodies:guards" } }, function(ev)
  local facts = fablex.actors.get(ev.actor)
end)
```

Filter keys: `templates` (any of), `tags` or `tags_any` (any of) and `tags_all` (all of). Every key given must match. Subscribing to an `actor.*` topic without a filter works but logs one warning per mod. Mods cannot emit `actor.*` topics. Actor events are delivered at the start of each frame within the frame budget; with a tiny budget they arrive late but in order, never dropped.

Measured on the mock (release build): 500 actors loading with 20 filtered subscribers that match none of them takes about 3 ms in total and builds no payloads. Choosing bodies costs about 0.1 ms per actor with 500 rules loaded (`cargo test --release -p fablex-character --test data_suite -- --ignored`), paid once when an actor's model is ready, not per frame.

## Why does this actor look like this?

In the in-game console:

```text
actor list
actor explain player
actor explain 4294967298
```

`actor explain` prints the actor's facts, tags and equipment, the body that won, which mod and rule chose it and why, the code if one applies, and every rule that lost with the reason it lost.

With no game running, ask `fablex check` the same question for a template:

```bash
fablex check ./FableExtMods --explain-template guard \
  --explain-fact area=bowerstone --explain-wear torso=guard_armour \
  --explain-actor-id 42
```

Without `--explain-actor-id`, a weighted pick or `chance` condition shows an example result and a note saying so; give the actor's persistent ID (and `--explain-seed` with the save's seed) to see exactly what the game would choose. Add `--json` for the machine-readable form.

## Codes

| Code | Meaning |
| :--- | :--- |
| `FX-E601` | A character data file does not parse, or defines an ID outside the mod's namespace |
| `FX-E602` | A reference does not resolve: unknown family, package, file or tag |
| `FX-E603` | A body package does not match its family's bones |
| `FX-W604` | The outfit does not fit the chosen body's family; vanilla body kept |
| `FX-W610` | Two mods' rules overlap; the later one wins |
| `FX-E611` | An exclusive claim or rule clashes with another mod |
| `FX-W612` | The chosen package is gone (mod removed); vanilla body used |
| `FX-I613` | The actor is on the player's exclusion list |

See the [error code catalog](/reference/error-codes/) for fixes.
