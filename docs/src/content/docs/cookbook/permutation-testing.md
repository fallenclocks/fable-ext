---
title: Load-order testing and repro files
description: Check that your mod gives the same values and co-save state in every valid load order, and replay bug reports.
---

FableExt applies `add`, `multiply` and `clamp` in fixed phases, whatever the load order, so most mods should give the **same result in every valid load order**. Load order can only change the outcome in two cases. Either two mods both use `set` or `override` on the same value without a priority or a `load_after`, or a script has side effects that depend on order.

## Check patches and pipelines across load orders

Pass `--permute N` and `--seed S` to `fablex check` to load your mod and its companion or test mods in `N` shuffled orders. Every order still respects `dependencies`, `optional_dependencies`, `load_after` and `requires_interfaces`:

```bash
fablex check ./test-mods --permute 100 --seed 42
```

For each order, FableExt compiles every `.patch.json` target into a patch plan and evaluates every Lua value pipeline. If any value changes between load orders, `fablex check` exits non-zero with `FX-E210`, which names the target and both orders.

To fix a difference:

- Use `add`, `multiply` and `clamp` instead of `set` when you adjust a base number.
- Use `set_if_default` for a default that other mods should be able to replace.
- If two mods override the same field on purpose, give the pipeline `override` a `priority`, or declare `load_after` in the manifest. Patches have no `priority`, so for two `set` patches `load_after` is the only way.

## Check scripted sessions in the mock game

You can also run the mock game in several valid load orders and check that the final co-save state is the same each time:

```bash
fablex run ./test-mods --frames 120 --permute 20 --seed 42
```

Add `--expect "some text"` to also require a log line in every one of those orders. The run fails and names the order in which the line is missing. With `--record-repro`, the archive holds the first order.

## Add permutation testing to GitHub Actions

FableExt ships a composite GitHub Action at `.github/actions/fablex-permute`. It runs `fablex check --permute` (and, with `run-mock: "true"`, `fablex run --permute`) but does not install FableExt, so put `fablex` on the runner's `PATH` first, or pass its path in `fablex-bin`:

```yaml
- name: Install the fablex CLI
  env:
    GH_TOKEN: ${{ github.token }}
  run: |
    gh release download --repo fallenclocks/fable-ext --pattern '*-linux-x64-cli.tar.gz'
    mkdir -p "$RUNNER_TEMP/fablex" && tar -xzf ./*-linux-x64-cli.tar.gz -C "$RUNNER_TEMP/fablex"
    echo "$RUNNER_TEMP/fablex" >> "$GITHUB_PATH"
- uses: fallenclocks/fable-ext/.github/actions/fablex-permute@main
  with:
    mods-dir: ./test-mods
    permutations: "100"
```

`run-mock: "true"` also needs `fablex-mock`. The Linux download above includes it.

## Record and replay `.fablex-repro` bug reports

A `.fablex-repro` archive (`fablex.repro/1`) holds one mock-game session: its bridge calls, frame ticks and per-session random seed. Record one with `--record-repro`:

```bash
fablex run ./my-mods --frames 600 --seed 42 --record-repro bug.fablex-repro
```

Use the same mod versions, configuration and ID table for replay. The runner restores the recorded load order, seed and starting co-save. It follows the recorded frame timing and lifecycle and returns the captured gameplay and actuator responses.

```bash
fablex run ./my-mods --repro bug.fablex-repro
```

The mock runner rebuilds the six RPG domains, player actor and item registry from its standard fixture and your local mods. It does not record individual domain reads, actor state changes or content registrations. Replay cannot produce a canary report or establish that a real game build is ready.

A replay fails if log rows differ or if a gameplay or actuator request changes, goes missing or runs an extra time. Numeric arguments must match exactly. Check the first reported frame or row and any mod digest warning. A changed mod digest alone is a warning, so you can replay against a proposed fix.

New recordings store a `fablex.mock/1` profile in `settings.toml`. It checks the bridge stream and initial co-save, then compares the final co-save, emitted events and supervisor decisions. Older mock recordings with empty settings and a matching synthetic header still support log and request checks. Internal changes that leave all checked results unchanged can go undetected. Use a fixed frame count and avoid live edits while recording.

The `fablex.repro/1` members are `manifest.json`, `bridge.jsonl`, `cosave.fablex`, `log.jsonl`, `settings.toml` and optionally `causal.json`. The archive contains no mod or game files. Review logs and saved mod data before sharing it. The game itself does not write these archives.
