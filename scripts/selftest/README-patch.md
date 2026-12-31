# Rehearse an address-library update

Run from the FableExt root with Python 3.11+, Git and the workspace Rust toolchain.
The first run may download locked dependencies and compile both workspaces.

```sh
python scripts/selftest/rehearse_patch.py
```

The driver finds Sledgehammer through Cargo metadata and verifies its Git revision
against the workspace pin. Use a clean checkout. Staged and unstaged changes
and untracked files other than Cargo's `.cargo-ok` marker stop the rehearsal.
Pass `--sledgehammer PATH` to select a matching checkout
root or `--cli PATH` to reuse a built FableExt CLI. Use trusted local builds.

The pinned test exports three synthetic builds to a temporary directory.
Each reviewed preview starts from the previous table, beginning with an independent
empty table. The driver validates each table and compares its stored and resolved
addresses with the fixture truth. In B the getter reuses the old setter location.
In C the health field moves from byte 32 to 40. The driver rescans A and B against
the final C table and checks resolved addresses against each original fixture
to catch regressions in shared signatures. A final Lua test reads synthetic
health and checks that writing it remains unavailable.

Success ends with **Synthetic patch rehearsal passed**. A failed command, skipped
test or mismatch returns a nonzero exit code. Temporary samples and tables are
removed on exit. The exporter reuses compiled crates only for the same verified
revision under `target/pinned-sledgehammer/<commit>`. Updating the pin starts a
fresh exporter build, even when the old checkout is still cached.
No game installation, live table, MCP server or player data is required. This drill
does not establish compatibility with any released game build.
