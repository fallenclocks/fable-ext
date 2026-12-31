# FableExt: notes for coding assistants

This file is for AI coding assistants such as Claude Code or Codex that work on FableExt itself.
[`CONTRIBUTING.md`](CONTRIBUTING.md) is the full guide. Below are the rules that the code does
not show.

The `AGENTS.md` and `CLAUDE.md` files under `crates/fablex-cli/templates/` are something else:
`fablex new` writes them into a mod project. They are not instructions for work on this repository.

## Hard rules

- **No game material, anywhere.** No game files, game code, keys, dumps or screenshots of them in
  the repository, in pull requests, issues, CI logs or artifacts. Test fixtures are made by hand.
  [`CLEAN_ROOM.md`](CLEAN_ROOM.md) has the full policy.
- **Single player only.** No online or multiplayer features. FableExt refuses to run next to a
  known anti-cheat module and never decrypts protected game files. Do not weaken either.
- **No personal names.** Do not name maintainers, testers or users in code, docs, commit messages,
  issues or comments. The licence credits in `THIRD-PARTY.md` are the exception.
- **Never push to `main`.** One issue, one branch, one pull request, squash-merged. Open the pull
  request and leave the merge to a maintainer, unless a maintainer asked you to merge.
- **Do not close, retitle or rewrite an issue you did not open** without asking.

## Building the address library

When someone gives you the folder of a Fable install and asks for the address library, the ID table
or offsets, follow
[`.claude/skills/build-address-library/SKILL.md`](.claude/skills/build-address-library/SKILL.md)
from top to bottom. Claude Code finds it by itself.

## Before opening a pull request

```bash
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check licenses bans sources
```

For a docs change, also run `npm ci && npm run build` in `docs/`. Recent pull requests use the
headings Why, What, Tests and Commands. Close the issue with `Closes #N`.

## The in-game test

A change to a path listed in
[`.github/ingame-test/required-paths.txt`](.github/ingame-test/required-paths.txt) turns the
"In-game test" status red. It goes green when someone with the game posts a report, or when the
pull request carries the `in-game test waived` label. The test needs the game, so a cloud session
cannot run it. Say in the pull request which listed paths you changed and what could behave
differently inside the game. Add the label only when a maintainer has said that the change is
waived.

## Easy to forget

- **A new `FX-` code** touches `crates/fablex-scene/src/diagnostics.rs` (and the length of its
  `ALL` array), `crates/fablex-cli/src/codes.rs`, the error code and troubleshooting pages under
  `docs/`, `docs/src/data/fx-codes.json`, and the count in `tests/e2e/test_harness_selfcheck.py`.
- **A new or changed Lua function** needs the generated reference:
  `FABLEX_UPDATE_LUA_DOCS=1 cargo test -p fablex-script --test lua_reference_docs`.
- **The stable Lua API** is locked in `sdk-types/stable_lua_api.json`. After you add a stable
  function, run `FABLEX_UPDATE_STABLE_API=1 cargo test -p fablex-script --test stable_api`. It only
  adds entries. Removing or changing one needs the deprecation described in the stability page.
- **The API list** (`/reference/api/`) is built from the Lua reference and the C header. After
  0.1.0 is released, add each new Lua or host function to `docs/src/data/api-added.json` with the
  version that adds it, such as `"fablex.player.jump": "0.2.0"`. A host function that does nothing
  in Fable yet also goes in `NATIVE_STATUS` in `docs/src/lib/api-index.mjs`.
- **A new host function** is a field added at the end of `FablexHostApi` in
  `crates/fablex-abi/src/vtable.rs`. It needs no ABI bump, because plugins check `struct_size`.
  `sdk-types/fablex_sdk.h` is generated from that crate: run
  `cargo run -p fablex-cli -- codegen` and never edit the header by hand (CI runs it with
  `--check`). The C++ wrapper `sdk-types/fablex.hpp` is written by hand.
- **There are two runtimes** behind `[core] runtime` (`crates/fablex-stage/src/core_runtime.rs`):
  Sledgehammer, the default, and FableExt's own as the fallback.
  A change to boot, hooks, crash handling or shutdown has to hold on both.
- **Sledgehammer is pinned** to one revision, in the workspace `Cargo.toml` and in
  `SLEDGEHAMMER_REV`. Read its code at that revision, and move both together.
- **`docs/public/api/*` is tracked.** Do not commit changes to it from a local docs build.
- **Windows-only code** is checked by the Windows CI jobs, not by a Linux build.
