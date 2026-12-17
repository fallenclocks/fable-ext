---
title: Load-Order Permutation Testing & Repro Files
description: Verify that your mod produces identical values and co-save state in every valid load order, and replay bug reports deterministically.
---

Because FableExt's phase-ordered value law applies `add`, `multiply`, and `clamp` independently of load order, well-behaved mods should produce the **same result in every valid load order**. The only place load order can change an outcome is an equal-priority override tie (two mods both using `set` or `override` without a priority or `load_after` constraint) or order-dependent script side effects.

## Check patches and pipelines across load orders

Pass `--permute N` and `--seed S` to `fablex check` to shuffle your mod alongside companion or test mods `N` times inside the solver's dependency constraints (`dependencies`, `optional_dependencies`, `load_after`, `requires_interfaces`):

```bash
fablex check ./test-mods --permute 100 --seed 42
```

For each valid load order, FableExt compiles every `.patch.json` target into a patch plan and evaluates every standing Lua value pipeline seam. If any selector or seam changes value between load orders, `fablex check` exits non-zero with `FX-E210` naming the exact target and both orders.

To fix a reported divergence:

- Prefer `add`, `multiply`, and `clamp` over `set` whenever you adjust a base number.
- Use `set_if_default` for gentle defaults that should yield to intentional overhauls.
- When two mods intentionally override the same field, declare an explicit `priority` or `load_after` relationship.

## Check scripted sessions in the mock game

You can also run the headless mock game across multiple valid load orders and assert that the final co-save state is identical in every order:

```bash
fablex run ./test-mods --frames 120 --permute 20 --seed 42
```

## Add permutation testing to GitHub Actions

FableExt ships a composite GitHub Action at `.github/actions/fablex-permute` that you can add to your mod repository in three lines:

```yaml
- uses: fallenclocks/fable-ext/.github/actions/fablex-permute@main
  with:
    mods-dir: ./test-mods
    permutations: "100"
```

Set `run-mock: "true"` as well if your repository includes scripted Lua tests alongside `fablex-mock`.

## Record and replay `.fablex-repro` bug reports

When a player or test hits a hard-to-reproduce script or supervisor bug, FableExt's flight recorder captures bridge calls, frame ticks, and the per-session PRNG seed into a `.fablex-repro` archive (`fablex.repro/1`). Repro archives hold only `manifest.json`, `bridge.jsonl`, `cosave.fablex`, `log.jsonl`, `settings.toml`, and optional `causal.json` — never game files or mod files — so they are safe to attach to public issue trackers.

Replay a report locally against your mod folder with the exact recorded seed and bridge responses:

```bash
fablex run ./my-mods --repro bug.fablex-repro
```
