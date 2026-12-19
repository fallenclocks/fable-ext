---
title: Performance Budget
description: Stated per-frame overhead budgets enforced in CI by fablex-bench, plus in-game self-test and startup timing metrics.
---

FableExt sits underneath every Fable mod, so its own per-frame cost matters more than any single mod's. Every pull request runs the `fablex-bench` frame-cost gate in release mode on the headless mock game and fails the build if any case exceeds its stated budget.

## Stated per-frame overhead budgets

All budgets apply to release builds (`--release`) over 400 measured frames after 100 warmup frames (`cargo run --release -p fablex-stage --features mockgame --bin fablex-bench`):

| Workload | Baseline measured (Windows x64) | CI median budget | CI p99 budget | What it guards |
| :--- | ---: | ---: | ---: | :--- |
| `idle_0_mods` (0 Lua, 0 native) | 0.4 µs med / 0.4 µs p99 | ≤ 150 µs | ≤ 1,000 µs | Pure framework tick overhead |
| `idle_10_mods` (10 Lua + 2 native) | 5.0 µs med / 7.5 µs p99 | ≤ 350 µs | ≤ 1,500 µs | Small mod list overhead |
| `idle_50_mods` (50 Lua + 4 native) | 21.8 µs med / 30.7 µs p99 | ≤ 1,000 µs | ≤ 3,500 µs | Large mod list + native timing overhead |
| `event_no_subscribers` (10 mods + 1 emit) | 5.0 µs med / 5.9 µs p99 | ≤ 400 µs | ≤ 1,500 µs | Unsubscribed event dispatch fast path |
| `timers_300_pending` (10 mods, 300 timers) | 5.7 µs med / 7.6 µs p99 | ≤ 600 µs | ≤ 2,000 µs | Pending timer queue scan |
| `log_1_line_per_frame` (1 mod + async log) | 3.8 µs med / 5.9 µs p99 | ≤ 350 µs | ≤ 1,500 µs | Non-blocking background log writer |
| `config_set_1_per_frame` (1 mod + `config.set`) | 3.3 µs med / 7.1 µs p99 | ≤ 500 µs | ≤ 2,000 µs | Debounced background settings writer |

:::note[Why CI budgets leave headroom above the 0.4–22 µs baselines]
Shared CI runners experience occasional hypervisor scheduling jitter. Budgets are set low enough to catch any synchronous disk I/O (~1–5 ms) or per-frame regression immediately while staying flake-free on virtualized runners.
:::

## Runtime frame-cost protections

- **Shared Lua frame budget:** `[lua] frame_budget_ms` (default `2.0` ms). Mods past the shared budget defer smoothly to the next frame with summed `dt`.
- **Per-mod instruction cap and cooperative tasks:** `[lua_limits] max_instructions_per_tick` (default `100,000`). Inside `fablex.task`, hitting the cap pauses cooperatively until the next frame with no `FX-W410` warning; in `on_tick`, event handlers, and timers it remains a hard stop (`FX-W410`).
- **Slow-mod detection:** Lua mods staying above `[lua] slow_mod_ms` (default `1.0` ms) warn (`FX-W411`) and throttle unless `throttle_slow_mods = false`. Native plugins staying above the same threshold warn once (`FX-W413`) and are never throttled; run `perf` in the in-game console to see both Lua mods and native plugins side by side.
- **Off-frame I/O:** Log writes (`fablex.jsonl`), mod settings overrides (`fablex.config.set`), and co-save file writes (`<save>.fablex`) all run on dedicated background writer threads so disk flushes and antivirus scanners never stall a game frame.

## Startup & I/O timing diagnostics

Every boot writes `"component": "fablex-timing"` lines to `FableExtMods/_runtime/logs/fablex.jsonl` covering Stage 0 scene check, address resolution, cache/VFS mounting, each native plugin and Lua mod load, Stage 1 total, and total time to first frame (`boot.to_first_frame`), plus any slow settings (> 5 ms) or co-save (> 4 ms) write. Run `fablex doctor` to print the previous session's startup breakdown.

The in-game self-test also records median and p99 tick overhead (idle vs fixture mods) and co-save write time into `_runtime/selftest/results.jsonl`.

## Running the gate locally

```bash
cargo run --release -p fablex-stage --features mockgame --bin fablex-bench
cargo run --release -p fablex-stage --features mockgame --bin fablex-bench -- --json
```
