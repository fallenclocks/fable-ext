# Contributing to FableExt

Thanks for helping. Bug reports, docs fixes, new tests and code are all welcome.

## Licensing of contributions (inbound = outbound)

There is no CLA and nothing to sign. By opening a pull request, you agree that your contribution is licensed under the same license as the files it changes:

- Files in an MIT directory (`crates/fablex-abi`, `crates/fablex-sdk`, `sdk-types/`, `schemas/`, `examples/`, `docs/`, `vortex-extension/`) are MIT.
- Everything else is MPL-2.0.
- A new file takes the license of the directory it is added to.

You keep the copyright to your work. The project's copyright line is "FableExt contributors", which includes you. See [`LICENSE`](LICENSE) for the full split.

Only contribute code you wrote yourself or code under a license compatible with the file you are adding it to. If you port or copy code from another project, say so in the pull request, keep its copyright notice in the file, and add it to [`THIRD-PARTY.md`](THIRD-PARTY.md). New Rust dependencies must pass `cargo deny check licenses` (see [`deny.toml`](deny.toml)).

## Never commit game material

These rules keep the repository safe from takedowns. CI enforces part of them, and reviewers enforce the rest.

- **No game files.** No game executables, DLLs, archives, databases, extracted assets (models, textures, audio, text), or files produced by the game such as logs, crash dumps or saves.
- **No keys or decryption code.** FableExt never decrypts protected game files and never ships keys. Assets are read only after the game itself has loaded them.
- **No code copied from the game.** The address library stores only IDs, offsets and short byte signatures, which identify a function without reproducing it.
- **Test fixtures are hand-made.** Write fixtures yourself, or generate them in the test, as the existing `.bxml` and archive tests do.
- **No online or multiplayer features.** FableExt is single player only.

## Before you open a pull request

```bash
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check licenses bans sources
```

For docs changes, run `npm ci && npm run build` in `docs/`.

## Not affiliated with Microsoft

FableExt is an unofficial fan project. Don't use Fable or Xbox logos or artwork in the repository, docs or release pages, and don't describe FableExt as official or endorsed.
