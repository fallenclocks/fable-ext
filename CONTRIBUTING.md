# Contributing to FableExt

Thanks for helping. Bug reports, docs fixes, new tests and code are all welcome.

## Licensing of contributions (inbound = outbound)

There is no CLA and nothing to sign. By opening a pull request, you agree that your contribution is licensed under the same license as the files it changes:

- Files in an MIT directory (`crates/fablex-abi`, `crates/fablex-sdk`, `crates/fablex-spatial`, `sdk-types/`, `schemas/`, `examples/`, `docs/`, `vortex-extension/`) are MIT.
- Everything else is MPL-2.0.
- A new file takes the license of the directory it is added to.

You keep the copyright to your work. The project's copyright line is "FableExt contributors", which includes you. See [`LICENSE`](LICENSE) for the full split.

Only contribute code you wrote yourself or code under a license compatible with the file you are adding it to. If you port or copy code from another project, say so in the pull request, keep its copyright notice in the file, and add it to [`THIRD-PARTY.md`](THIRD-PARTY.md). New Rust dependencies must pass `cargo deny check licenses` (see [`deny.toml`](deny.toml)).

## Never commit game material

These rules protect the repository from takedowns. CI enforces some of them and reviewers check the rest. The full policy is in [CLEAN_ROOM.md](CLEAN_ROOM.md).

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

For docs changes, run `npm ci && npm run build` in `docs/`. Every `lua`, `json` and `toml` code block in the docs is checked against the Lua stubs and the schemas by `cargo test -p fablex-cli --test docs_code_blocks`. Mark a block that is deliberately partial with `nocheck` after the language (```` ```json nocheck ````).

Every night, [`nightly.yml`](.github/workflows/nightly.yml) runs the tests around our `unsafe` code in [Miri](https://github.com/rust-lang/miri), which reports undefined behaviour and data races, and runs the [fuzz tests](fuzz/README.md). If you change `unsafe` code, you can run Miri yourself first. It needs `cargo-nextest`:

```bash
rustup toolchain install nightly --component miri,rust-src
MIRIFLAGS="-Zmiri-disable-isolation -Zmiri-ignore-leaks" cargo +nightly miri nextest run --lib --tests -p fablex-sdk
```

## In-game test reports

Unit tests and the WARP CI host can't show that hooks, boot, crash handling, the proxy DLL or asset loading still work inside a real game. Pull requests that change those parts need an **in-game test report** before they can merge. The "In-game test" status on the pull request says whether yours does and why.

### Which pull requests need one

Those that change a path listed in [`.github/ingame-test/required-paths.txt`](.github/ingame-test/required-paths.txt): the proxy, the runtime core (`fablex-stage`), the engine bridge (hooks, overlay, VFS), address library resolution and the ID table, and the asset loading VFS. Docs, the Lua API, the CLI, the `fablex run` mock game, file formats, tests and tooling don't need one, and their status passes on its own.

### How to make a report

1. Download the bundle from the **Self-test bundle** comment on the pull request. CI keeps that one comment up to date with a direct link to the `fable-ext-selftest-win64` artifact built for the latest commit (it says "building" while a new push builds). Use that bundle, not an older one: the report names the commit and the exact bundle it was built from. Without the comment, the same artifact is on the pull request's **Self-test bundle** workflow run. The bundle is built only for pull requests that change an in-game test path or the bundle's own scripts and test mods, which are the ones that can need a report.
2. Follow `README.txt` in the bundle and double-click `Run-SelfTest.cmd`. Until Fable is out, the test game is Cyberpunk 2077 (Steam).
3. When it finishes, it offers to post the report comment to the pull request for you. It shows the pull request and the GitHub account it will post as, and posts only if you answer `y`. It posts with your own [GitHub CLI](https://cli.github.com/) login (`winget install --id GitHub.cli`, then `gh auth login`); no token comes from the bundle or this repository. Wrong account? Answer `n`, run `gh auth switch` or `gh auth login`, then `.\selftest.ps1 -PostReport "local\selftest\<time>"`. Without `gh`, or if you'd rather not, the same comment is on your clipboard (also saved as `pr-comment.md` in `local\selftest\<time>`): paste it on the pull request without editing it. `-NoPost` skips the question.

The comment holds a one-line JSON report (`ingame-report.json`) with the commit, the bundle hash, the game build, the game EXE's SHA-256 and each check's result. It contains no file paths or user names. The "In-game test" status then checks that:

- the report's commit is the pull request's latest commit, or an earlier one after which no path on the list changed,
- the bundle hash matches a bundle CI built from that commit (the runner hashes every file in the bundle before it starts, so a changed or mixed-up bundle is caught),
- the run passed, including the `full` scenario.

A report shows which build was tested. It can't prove that the run was real, because anyone can edit a file on their own PC. Signed reports solve that.

### Signed reports from trusted testers

A report signed with a key on the trusted tester list gets the **verified in game** label and satisfies the check. Without a signature, a report satisfies the check only when a maintainer posted it. A report from anyone else is still welcome as evidence, and a maintainer can re-run the test.

To become a trusted tester:

1. Make a signing key on your own PC (Windows has `ssh-keygen` built in; on Windows 10, install Settings > Apps > Optional features > OpenSSH Client if it's missing):
   ```
   ssh-keygen -t ed25519 -f "%USERPROFILE%\.ssh\fablex_ingame" -C "fablex in-game tester"
   ```
   A passphrase is recommended. ssh-keygen asks for it when a report is signed.
2. Open a pull request that adds one line with your **public** key (`fablex_ingame.pub`) to [`.github/ingame-test/allowed_signers`](.github/ingame-test/allowed_signers):
   ```
   your-github-login namespaces="fablex-ingame-report" ssh-ed25519 AAAA... fablex in-game tester
   ```
   A maintainer merges it if they trust you. The gate reads this file from `main` only.
3. Run the self-test with your key: set the environment variable `FABLEXT_SIGNING_KEY` to the key's path once (`setx FABLEXT_SIGNING_KEY "%USERPROFILE%\.ssh\fablex_ingame"`, then open a new window), or run `.\selftest.ps1 -SignKey <path>`. The pasted comment then carries a signature block.

Never share the private key file (the one without `.pub`), and never put it in the repository, a pull request or a CI secret. If a key leaks, open a pull request removing its line.

### Waiving the check

A maintainer can add the **in-game test waived** label when a change on a listed path can't affect the game, for example a comment-only edit. Only people with triage access can add labels.

## Symbolizing a player crash dump (maintainers)

Every release publishes a separate `win64-symbols.zip` archive (self-test bundle runs upload their
own symbols artifact) containing the line-table PDBs for every shipped DLL and EXE (`version/fablex_proxy_sledgehammer.pdb`,
`fallback-winhttp/fablex_proxy_sledgehammer.pdb`, `fablex_core.pdb`, `fablex_crashwatch.pdb`, `fablex.pdb`,
`fablex_mock.pdb`).

1. Read `fablex_version` and `fablex_commit` from `environment.json`, `last_boot.json`, or the
   `FX-I001` line in the crash report zip to find the matching release tag or CI run.
2. Download and extract the matching `fable-ext-<tag>-win64-symbols.zip` to a local folder (for
   example `C:\symbols\fablex-0.1.0`).
3. Open `crash.dmp` in WinDbg (`cdb -z crash.dmp -y "C:\symbols\fablex-0.1.0;srv*https://msdl.microsoft.com/download/symbols" -c ".ecxr; kn; q"`).
   The debugger matches each module's RSDS GUID and age to the extracted PDB and resolves function
   names and source line numbers inside `fablex_core.dll` and the proxy.

## Distributing the SDK crates (release runbook)

`fablex-abi`, `fablex-sdk`, and `fablex-bridge-api` are distributed only through the
GitHub release tag (`fablex new --lang rust` pins `git = "https://github.com/fallenclocks/fable-ext", tag = "v..."`)
and the standalone `win64-sdk-cli.zip` / `linux-x64-cli.tar.gz` archives (`--sdk-path`), not
crates.io (#282). Do not add local `readme` paths to SDK crate manifests without also updating
`scripts/release/stage_rust_sdk.py` and `scripts/release/verify_release.py`.

Verify the staged standalone SDK workspace before tagging by running the **FableExt Release**
workflow dry run (`workflow_dispatch`).

## Not affiliated with Microsoft

FableExt is an unofficial fan project. Don't use Fable or Xbox logos or artwork in the repository, docs or release pages, and don't describe FableExt as official or endorsed.
