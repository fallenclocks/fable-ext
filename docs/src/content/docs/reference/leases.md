---
title: Actor control leases
description: How one mod at a time gets control of an actor, the camera, input or game speed, how refusals work, and when leases end.
---

When two mods move the same NPC, or both take the camera, they break each other, and players often blame the wrong mod. A **lease** prevents that. While one mod holds it, another mod that asks for the same thing is refused, and the refusal says who holds it and why (the holder's tag). Leases are not saved, so they end at the latest when a save loads.

:::note[What exists today]
Leases, refusals and automatic release work on every build (capability `core.leases`). Two kinds have an effect in the game, `ai_pause` and `equipment_hide`. The mock game (`fablex run`) records them, and in the real game they are [experimental](/reference/experimental/) and stay off until we have written the part that talks to the game. Cutscene takeover will follow once we know where the game starts a cutscene.
:::

## Kinds

A lease is on a key: a **kind**, an **actor** (or none, for world-wide kinds) and an optional **sub-key**. Built-in kinds:

| Kind | Actor | Sub-key | Effect while held |
| :--- | :--- | :--- | :--- |
| `actor_control` | required | optional | None. It only coordinates mods (a scene, a follower command). |
| `camera` | none | optional | None. It only coordinates mods. |
| `input` | none | optional | None. It only coordinates mods. |
| `time_scale` | none | optional | None. It only coordinates mods. |
| `ai_pause` | required | optional | The actor's AI is paused. Needs `leases.ai_pause`. |
| `equipment_hide` | required | the slot name | The slot is not drawn. Inventory and stats do not change. Needs `leases.equipment_hide` and an `intent`. |

Mods can name their own kinds `<mod_id>:<name>` (lowercase letters, digits, `_`, `.`). Acquiring a kind under your own prefix registers it; `fablex.leases.register_kind` registers it up front so other mods can acquire it before you do. Another mod's kind that nobody registered is an error, which catches typos.

`equipment_hide` needs an **intent**: `cosmetic` (the player chose a look), `gameplay` (a rule of the mod) or `scene` (an animation needs it out of the way). `actor explain` and other mods use it to tell them apart. Slot names are the ones the game and mods register. There is no fixed numbered slot list.

## Priority and refusals

Each request has a priority: `low`, `normal` (default) or `high`. A strictly higher priority takes the lease from its holder, and an equal or lower one is refused. A mod that asks again for a lease it already holds is refused too. Keep `high` for things the player started and expects to finish.

## When leases end

| Reason | When | Holder's `on_release` runs |
| :--- | :--- | :--- |
| `released` | The holder released it (or its `<close>` variable went out of scope). | No |
| `preempted` | A higher-priority request took it (`by`, `by_tag` say who). | Yes |
| `save_load` | A save loaded. | Yes |
| `despawn` | The actor left the world. | Yes |
| `takeover` | The core took everything back, for example a cutscene (`detail`). | Yes |
| `quarantine` | The holder was quarantined. | No |
| `unload` | The holder was unloaded or hot-reloaded. | No |

The callback runs after FableExt has removed the lease and undone its effect, so it may acquire again. FableExt undoes the effect however the lease ends. A crashed or quarantined mod can't leave an actor frozen or a helmet invisible.

## Lua

```lua
local lease, refusal = fablex.leases.acquire{
  kind = "actor_control",
  actor = "4242",            -- a handle, an actor from fablex.actors, or a persistent ID string
  tag = "escort quest",
  on_release = function(ev)
    fablex.log.info("lost the escort: " .. ev.reason)
  end,
}
if not lease then
  if refusal.reason == "held" then
    fablex.log.info(refusal.holder .. " is using this actor (" .. refusal.tag .. ")")
  else
    fablex.log.info(refusal.message)
  end
  return
end
lease:release()
```

With Lua 5.4's `<close>`, the lease ends with the block, even when the block raises an error:

```lua
do
  local cam <close> = fablex.leases.acquire{ kind = "camera", tag = "photo mode" }
  -- ... use the camera
end
```

Hiding a slot for a scene:

```lua
if fablex.leases.available("equipment_hide") then
  local hood, refusal = fablex.leases.acquire{
    kind = "equipment_hide", actor = "4242", key = "head", intent = "scene", tag = "haircut",
  }
  if hood then
    -- Do the work here, while the slot is hidden. The block below ends the lease on exit.
    do
      local _scope <close> = hood
      -- ... play the haircut scene
    end
  else
    fablex.log.info("could not hide the head slot: " .. refusal.message)
  end
end
```

Keep the work inside the scope of the `<close>` variable. A `<close>` variable declared directly in an `if` block ends the lease at that block's `end`, so acquiring and then doing nothing inside the block releases it at once.

`fablex.leases.check(kind, actor, key)` tells who holds a lease without asking for it, and `fablex.leases.mine()` lists yours. See the [Lua reference](/reference/lua/) for every function.

## When someone else holds the lease

There is no `lease.*` event on the bus, so your mod isn't told when a lease it was refused becomes free. You can poll `fablex.leases.check(kind, actor, key)`, for example once a second (every frame is too often). Or agree with the other mod on an interop API (see [Expose a framework API](/cookbook/expose-a-framework-api/)), so that one can ask the other to hand it over. In a refusal, `holder` and `tag` are set only when the reason is `held`. When the reason is `unsupported` (FableExt can't do this in the game yet), `holder` is `nil` and `capability` names what is missing, so check the reason before building a message from `refusal.holder`.

## Rust

```rust
use fablex_sdk::{LeasePriority, LeaseSpec, SdkError};

fn start_scene(host: &fablex_sdk::HostApi<'_>, npc: u64) -> Result<(), SdkError> {
    let spec = LeaseSpec::actor("actor_control", npc)
        .priority(LeasePriority::High)
        .tag("tavern scene");
    match host.lease_acquire(&spec, Some(|ev: &fablex_sdk::LeaseEvent| {
        // preempted, save_load, despawn or takeover
        let _ = &ev.reason;
    })) {
        Ok(guard) => {
            // The lease ends when `guard` drops. `guard.into_token()` keeps it longer.
            drop(guard);
            Ok(())
        }
        Err(SdkError::LeaseHeld { holder, tag, .. }) => {
            host.log(fablex_sdk::FablexLogLevel::Info, &format!("{holder} has it: {tag}"))
        }
        Err(e) => Err(e),
    }
}
```

## C and C++

```c
#include "fablex_sdk.h"
#include <string.h>

/* Builds a FablexStr from a C string. */
static struct FablexStr fx_str(const char *s) {
    struct FablexStr out = { (const uint8_t *)s, strlen(s) };
    return out;
}

static void on_lease_released(void *user_data, uint64_t token, struct FablexStr event_json) {
    /* event_json says why: preempted, save_load, despawn or takeover */
    (void)user_data; (void)token; (void)event_json;
}

static void pause_npc(const FablexHostApi *host, struct FablexStr mod_id, uint64_t npc_id) {
    uint64_t token = 0;
    FablexStatus st = host->lease_acquire(host->host_ctx, mod_id, fx_str("ai_pause"), npc_id,
                                          fx_str(""), 1 /* normal */, fx_str("conversation"),
                                          fx_str(""), on_lease_released, NULL, &token);
    if (st == FablexStatus_ErrConflict) {
        /* host->lease_check(...) writes the holder as JSON */
        return;
    }
    /* ... */
    host->lease_release(host->host_ctx, mod_id, token);
}
```

`lease_acquire` returns `ErrConflict` when someone holds the lease, `ErrDomainUnavailable` when an effect kind is not live on this build, `ErrNotFound` for an unknown mod kind and `ErrInvalidArg` for a malformed request. The release callback receives the token and the event as JSON. These three functions were appended to `FablexHostApi` without a minor version bump: check `struct_size` before using them, as the Rust SDK does.

The `input` lease only coordinates. To really keep keys and the mouse from the game, a native plugin calls [`input_capture`](/reference/plugin-input/).

## Diagnostics

`actor explain` in the [console](/reference/console/) lists each lease on the actor with its holder, kind, slot, tag, priority and intent. The runtime log (and so every crash bundle's recent log) records who holds what, at most once a second when it changes.
