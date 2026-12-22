---
title: Performance budget
description: What FableExt itself may cost per frame, how that is measured, and what it measures today.
---

Every mod runs on top of FableExt, so its own cost per frame has a limit. Each pull request that changes code runs the real runtime in release mode, without a game, and fails if one of these budgets is exceeded. At 60 frames per second a frame lasts 16,667 µs.

| Mods installed | Median budget | 99th percentile budget | Measured median | Measured 99th percentile |
| :--- | ---: | ---: | ---: | ---: |
| None | 50 µs | 250 µs | 1 µs | 11 µs |
| 10 idle Lua mods and 2 idle native plugins | 150 µs | 600 µs | 22 µs | 46 µs |
| 50 idle Lua mods and 4 idle native plugins | 300 µs | 1,200 µs | 42 µs | 79 µs |
| 1 Lua mod that sends an event nobody listens to | 100 µs | 500 µs | 14 µs | 27 µs |
| 10 Lua mods with 300 waiting timers | 100 µs | 500 µs | 18 µs | 35 µs |
| 1 Lua mod that writes a log line every frame | 250 µs | 1,000 µs | 41 µs | 65 µs |
| 1 Lua mod that changes a setting every frame | 150 µs | 600 µs | 23 µs | 45 µs |

The measured numbers come from one run of 3,000 frames per row on a 2.1 GHz Linux cloud server in December 2026. The budgets leave room for slower, shared build machines, so a small slowdown can stay under them.

## What is not measured

- **The game.** The numbers cover one runtime tick. The hook that calls it, the overlay and the game's own reaction are not included.
- **What mods do.** Lua mods share a separate limit, `[lua] frame_budget_ms`. See [Runtime Boot & Config](/reference/runtime-config/).

## Run it yourself

This needs Linux and a C compiler:

```bash
cargo test --release -p fablex-stage --test frame_cost -- --ignored --nocapture
```
