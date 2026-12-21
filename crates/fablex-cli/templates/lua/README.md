# __NAME__

A FableExt Lua mod.

| Do this | Command |
| --- | --- |
| Run unit tests | `fablex test .` |
| Run it in the mock game | `fablex run .` |
| Try it in Fable | `fablex dev --game "<Fable folder>"` |
| Edit with hot reload | `fablex run . --watch` |
| Check it before release | `fablex check ..` |
| Refresh SDK types & schemas | `fablex sync-sdk .` |
| Package it for Nexus | `fablex pack . --fomod` |

## Run from VS Code

Open this folder as your workspace with `fablex` on your `PATH`. Choose **Terminal > Run Task**
and type **FableExt**. Choose **Run Lua unit tests** to run `tests/*.test.lua`, **Run in mock game**
for a single run, **Watch in mock game** for hot reload, or **Package for FOMOD** to build the zip.
Stop the watcher with **Terminal > Terminate Task**. Tasks only run when you start them.

Your code is in `scripts/init.lua` and starter unit tests live in `tests/smoke.test.lua`. Open this
folder in VS Code with the **Lua** extension (by sumneko) for autocomplete; the API types live in
`.fablex/types/fablex_api.lua` and JSON schemas live in `.fablex/schemas/`. After updating FableExt,
run `fablex sync-sdk .` to refresh both.

Docs: https://fablex.dev/tutorials/first-lua-mod/
