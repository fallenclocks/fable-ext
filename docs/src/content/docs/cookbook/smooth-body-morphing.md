---
title: "Smooth body morphing (experimental)"
description: Make a character's body change gradually, the way the classic Fable games did with strength, weight, alignment and age. Declare morph channels, ship a body with matching shape keys, and drive the channels from Lua, Rust or C.
---

:::caution[Experimental: not in Fable yet]
Everything on this page works today in the mock game (`fablex run`) and is saved with the game. Making the engine draw the changed body is not written yet, and has to wait until the game is out (see [Experimental features](/reference/experimental/)). Until then `fablex.morphs.set` returns `"not_applied_yet"` and `fablex.has("morphs.apply")` is false. A mod you write now will start working in the game when that capability turns on, without changes on your side. You can follow the progress in epic #212.
:::

In the classic Fable games the hero's body followed how you played. It got more muscular as strength rose and heavier from eating, a little at a time. With FableExt a mod can do the same, and several mods can shape one body without fighting over it.

## How it fits together

1. **A channel** is a named body shape, such as `my_mod:muscle`, declared in a mod's `character/morphs.json` with a range and a default.
2. **A body mesh** carries a shape key (glTF morph target) with the same name. You make it in Blender like any other shape key.
3. **Mods write values.** Each mod writes its own value per actor per channel. FableExt adds the channel default, the body package's `shape_defaults` and every mod's value, then clamps the sum to the range. A strength mod and a weight mod on the same channel add up, and clearing one leaves the other.
4. **Changes take time.** With `over = 30`, the value eases from where it is now to the new target over 30 seconds. A new write midway starts from the current value, so the body doesn't jump.
5. **Values are saved** in the writing mod's per-actor save data, so a loaded save shows the right body at once. Pass `save = false` for something temporary, such as a potion that wears off.

## 1. Declare the channel

`character/morphs.json` in your mod (schema `schemas/character_morphs.schema.json`):

```json
{
  "channels": [
    { "id": "my_mod:muscle", "min": 0, "max": 1, "default": 0,
      "description": "Arm, chest and back muscle. 0 is the base body." },
    { "id": "my_mod:weight", "min": -1, "max": 1, "default": 0,
      "description": "Thin (-1) to heavy (1)." }
  ]
}
```

Channel IDs are in the declaring mod's namespace. Other mods may write to them, but nobody can write to a channel that no installed mod declares (`FX-E602`). Usually a body framework declares the channels and many small mods drive them.

## 2. Ship a body with matching shape keys

In Blender, add shape keys to the body named like the channels (`my_mod:muscle`). If you prefer plain names (`Muscle`), set **Morph channels of** in the FableExt panel to your mod ID and the add-on maps `Muscle` to `my_mod:muscle` in the sidecar. `fablex mesh check --mod <folder>` warns (`FX-E235`) about a shape key no installed mod's channel drives, and (`FX-E231`) about a shape key whose offsets are all zero or broken. See the [glTF conventions](/architecture/gltf-conventions/).

A body package can also set starting values with `shape_defaults` in `character/bodies.json`; they are added to every mod's value while that package is on the actor:

```json
{
  "packages": [
    { "id": "my_mod:stocky", "family": "my_mod:standard", "mesh": "bodies/stocky.modelbin",
      "shape_defaults": { "my_mod:weight": 0.25 } }
  ]
}
```

## 3. Drive it from Lua

```lua
local CHANNEL = "my_mod:muscle"

-- Grow toward the strength-based shape over 30 seconds whenever strength changes.
local function update()
  local player = fablex.actors.player()
  if not player or not fablex.stats.is_available() then
    return
  end
  local target = math.min(1, fablex.stats.get("fable:strength") / 100)
  local status, err = fablex.morphs.set(player, CHANNEL, target, { over = 30 })
  if status == nil then
    fablex.log.warn(err)
  end
end

fablex.every(1, update)
```

| Function | What it does |
| :--- | :--- |
| `fablex.morphs.set(actor, channel, value, { over, curve, save })` | Sets this mod's value. `over`: seconds (0 to 3600). `curve`: `"smooth"` (default) or `"linear"`. `save`: default `true`. Returns `"applied"`, `"pending"` (actor not loaded; applied when its model is ready) or `"not_applied_yet"`, or `nil` and an error. |
| `fablex.morphs.get(actor, channel)` | This mod's own target, or `nil`. |
| `fablex.morphs.value(actor, channel)` | The composed value right now, from every mod. |
| `fablex.morphs.clear(actor [, channel])` | Removes this mod's values (saved ones too). |
| `fablex.morphs.channels()` | Every declared channel. |
| `fablex.morphs.explain(actor)` | Per channel: the value, the default, the body's share and each mod's contribution. |

An actor can be a handle, an actor table from `fablex.actors`, or a persistent ID string. Writes to an actor that is not loaded are kept and applied when it next loads. Actors on the player's [exclusion list](/reference/character-data/#the-players-exclusion-list) are left alone: writes are refused with `FX-I613`. The full reference is [fablex.morphs](/reference/lua/morphs/).

The example mod [`examples/lua-muscle-morph`](https://github.com/fallenclocks/fable-ext/tree/main/examples/lua-muscle-morph) does all of this and runs in the mock game: `fablex run examples/lua-muscle-morph`.

## From Rust or C

Native plugins write to the same channels, so their values add up with those of Lua mods.

```rust
use fablex_sdk::MorphOptions;

let now = host.morph_get(actor_id, "my_mod:muscle")?.unwrap_or(0.0);
host.morph_set(actor_id, "my_mod:muscle", now + 0.1, MorphOptions::over(20.0))?;
```

```c nocheck
/* Check host->struct_size reaches morph_set first (see below). */
const char ch[] = "my_mod:muscle";
const char me[] = "my_mod";
struct FablexStr mod_id = { (const uint8_t*)me, sizeof(me) - 1 };
struct FablexStr channel = { (const uint8_t*)ch, sizeof(ch) - 1 };
uint32_t status = 0;
FablexStatus st = host->morph_set(host->host_ctx, mod_id, actor_id, channel,
                                  0.6f, 20.0f /* seconds */, 0 /* flags */, &status);
/* status: FABLEX_MORPH_APPLIED, FABLEX_MORPH_PENDING or FABLEX_MORPH_NOT_APPLIED_YET */
```

`fablex::Host` (the C++ wrapper in `fablex.hpp`) has no morph method yet: call `host.raw()->morph_set(...)` the same way, using `host.raw()->host_ctx`.

In C the host table has `morph_set` (with `FABLEX_MORPH_LINEAR` and `FABLEX_MORPH_NO_SAVE` flags and a `FABLEX_MORPH_*` status out-parameter), `morph_get`, `morph_value` and `morph_clear`. They were added to `FablexHostApi` without an ABI bump: check `struct_size` before use, as for the lease functions.

## Outfits

An outfit follows a morph only if its own mesh has the same shape keys. The game's own outfits won't have shape keys that a mod invented, so the body shape doesn't show under them. There are two ways around it, and the first is better where it works:

- Shape through bones (bone offsets, issue #76) where you can, since every skinned outfit follows bones.
- Ship outfits with matching shape keys and declare the body family they fit (`fits` in `character/bodies.json`).

## Seeing what happened

`actor explain` in the [console](/reference/console/) and crash bundles list, per channel, the value, the default, the body package's share and each mod's contribution, and whether the total was clamped. `fablex.morphs.explain(actor)` returns the same in Lua.

## Performance

Transitions advance once per frame in native code. Only actors whose values changed are sent to the engine, at most 32 per frame with the player first. Steps under 0.001 are added to the next one. Actors that have settled cost nothing.
