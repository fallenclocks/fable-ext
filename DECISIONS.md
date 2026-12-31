# Address library decisions

- Keep the Cargo manifest, every locked Sledgehammer package and `SLEDGEHAMMER_REV` on one full revision from merged upstream history. The local preparation script runs a separate trusted checkout. Check that checkout for `scripts/discovery/prepare.py` before using the shortcut.
- Start with a private offline report. A valid empty table means that the file scan found no supported reads. The consumer's readiness check and a maintainer's release decision remain separate.
- Count one request per role. An intermediate pointer, a duplicate display and an alternative getter confer no extra coverage. Recheck the current build, table and observations before using a private draft. Keep conflicting observations and withdraw the draft if support disappears.
- The Windows test host calls the C-ABI world callback through a Rust closure. The ImGui tests share the crate-wide context lock because the context is process-global.
- Give each verified Sledgehammer revision its own patch rehearsal build directory. Cargo treated an older path dependency as fresh after a pin change and tried to compile the new exporter against it.
