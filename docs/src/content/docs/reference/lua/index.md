---
title: Lua API reference
description: Every function a Lua mod can call, one page per fablex table, generated from the LuaLS stubs.
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

Every function a Lua mod can call, generated from the same stubs your editor uses for autocomplete (`.fablex/types/fablex_api.lua` in a scaffolded mod). Every example on these pages runs in the mock game in CI.

**Stability (`0.1.0`):** Functions that don't depend on the game are **Stable from launch**. Functions that reach into the game are **Preview until verified in game**: they can still change until we have checked them in Fable, and the release notes list every change with its replacement. Functions marked **Experimental** do nothing in Fable yet, because the part that talks to the game isn't written. Don't build a mod for launch on them (see [Experimental features](/reference/experimental/)). `fablex.domains` is **Parked (`0.x-experimental`)**. See the [stability policy](/reference/stability/). To search every function at once, native plugin calls included, use the [API list](/reference/api/). From a terminal, `fablex api <name>` prints the same information.

| Page | Stability | Functions |
| :--- | :--- | :--- |
| [fablex: timers, tasks & lifecycle](/reference/lua/fablex/) | Stable from launch | 8 |
| [fablex.log](/reference/lua/log/) | Stable from launch | 5 |
| [fablex.config](/reference/lua/config/) | Stable from launch | 5 |
| [fablex.cosave](/reference/lua/cosave/) | Stable from launch | 10 |
| [fablex.events](/reference/lua/events/) | Stable from launch | 3 |
| [fablex.hooks](/reference/lua/hooks/) | Stable from launch | 2 |
| [fablex.pipeline](/reference/lua/pipeline/) | Stable from launch | 9 |
| [fablex.mod](/reference/lua/mod/) | Stable from launch | 4 |
| [fablex.interop](/reference/lua/interop/) | Stable from launch | 4 |
| [fablex.contracts](/reference/lua/contracts/) | Stable from launch | 3 |
| [fablex.act](/reference/lua/act/) | Preview until verified in game | 10 |
| [fablex.player](/reference/lua/player/) | Preview until verified in game | 9 |
| [fablex.inventory](/reference/lua/inventory/) | Preview until verified in game | 5 |
| [fablex.content](/reference/lua/content/) | Experimental: not in Fable yet | 4 |
| [fablex.stats](/reference/lua/stats/) | Preview until verified in game | 4 |
| [fablex.residents](/reference/lua/residents/) | Preview until verified in game | 4 |
| [fablex.settlements](/reference/lua/settlements/) | Preview until verified in game | 4 |
| [fablex.addr](/reference/lua/addr/) | Preview until verified in game | 9 |
| [fablex.world](/reference/lua/world/) | Preview until verified in game | 5 |
| [fablex.ui](/reference/lua/ui/) | Preview until verified in game | 11 |
| [fablex.input](/reference/lua/input/) | Preview until verified in game | 4 |
| [fablex.leases](/reference/lua/leases/) | Preview until verified in game | 6 |
| [fablex.actors](/reference/lua/actors/) | Experimental: not in Fable yet | 3 |
| [fablex.tags](/reference/lua/tags/) | Experimental: not in Fable yet | 4 |
| [fablex.bodies](/reference/lua/bodies/) | Experimental: not in Fable yet | 4 |
| [fablex.morphs](/reference/lua/morphs/) | Experimental: not in Fable yet | 6 |
| [fablex.domains (parked)](/reference/lua/domains/) | Parked (`0.x-experimental`) | 29 |
