---
title: Lua API reference
description: Every function a Lua mod can call, one page per fablex table, generated from the LuaLS stubs.
---

<!-- Generated from sdk-types/fablex_api.lua and docs/lua-api-notes.toml. Do not edit: run `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`. -->

Every function a Lua mod can call, generated from the same stubs your editor uses for autocomplete (`.fablex/types/fablex_api.lua` in a scaffolded mod). Every example on these pages runs in the mock game in CI.

The shape of these functions is stable from launch, except `fablex.ui` and `fablex.domains`; see the [stability policy](/reference/stability/). From a terminal, `fablex api <name>` prints the same information.

| Page | Functions |
| :--- | :--- |
| [fablex: timers, tasks & lifecycle](/reference/lua/fablex/) | 8 |
| [fablex.log](/reference/lua/log/) | 5 |
| [fablex.config](/reference/lua/config/) | 5 |
| [fablex.cosave](/reference/lua/cosave/) | 10 |
| [fablex.events](/reference/lua/events/) | 3 |
| [fablex.hooks](/reference/lua/hooks/) | 2 |
| [fablex.pipeline](/reference/lua/pipeline/) | 9 |
| [fablex.mod](/reference/lua/mod/) | 3 |
| [fablex.interop](/reference/lua/interop/) | 4 |
| [fablex.contracts](/reference/lua/contracts/) | 3 |
| [fablex.act](/reference/lua/act/) | 9 |
| [fablex.player](/reference/lua/player/) | 9 |
| [fablex.inventory](/reference/lua/inventory/) | 5 |
| [fablex.content](/reference/lua/content/) | 4 |
| [fablex.stats](/reference/lua/stats/) | 4 |
| [fablex.addr](/reference/lua/addr/) | 8 |
| [fablex.world](/reference/lua/world/) | 5 |
| [fablex.ui](/reference/lua/ui/) | 11 |
| [fablex.leases](/reference/lua/leases/) | 6 |
| [fablex.actors](/reference/lua/actors/) | 3 |
| [fablex.tags](/reference/lua/tags/) | 4 |
| [fablex.bodies](/reference/lua/bodies/) | 4 |
| [fablex.morphs](/reference/lua/morphs/) | 6 |
| [fablex.domains (parked)](/reference/lua/domains/) | 29 |
