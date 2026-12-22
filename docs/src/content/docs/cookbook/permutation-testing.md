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
- When two mods intentionally override the same field, give the pipeline `override` an explicit `priority`, or declare `load_after` in the manifest (patches have no `priority`: `load_after` is the only way to order two `set` patches).

## Check scripted sessions in the mock game

You can also run the headless mock game across multiple valid load orders and assert that the final co-save state is identical in every order:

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

`run-mock: "true"` also needs `fablex-mock`, which the Linux download does not include yet: build it from source (see [The tools](/tutorials/#the-tools)) or run that job on Windows with the `win64-sdk-cli` zip.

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
