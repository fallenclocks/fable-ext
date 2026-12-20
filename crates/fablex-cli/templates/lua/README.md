# __NAME__

A FableExt Lua mod.

| Do this | Command |
| --- | --- |
| Run it in the mock game | `fablex run .` |
| Try it in Fable | `fablex dev --game "<Fable folder>"` |
| Edit with hot reload | `fablex run . --watch` |
| Check it before release | `fablex check ..` |
| Package it for Nexus | `fablex pack . --fomod` |

## Run from VS Code

Open this folder as your workspace with `fablex` on your `PATH`. Choose **Terminal > Run Task**
and type **FableExt**. Choose **Run in mock game** for a single run, **Watch in mock game**
for hot reload, or **Package for FOMOD** to build the zip. Stop the watcher with
**Terminal > Terminate Task**. Tasks only run when you start them.

Your code is in `scripts/init.lua`. Open this folder in VS Code with the **Lua** extension
(by sumneko) for autocomplete; the API types live in `.fablex/types/fablex_api.lua`.
After updating FableExt, copy `fablex_api.lua` and `fablex_api.json` from the `sdk-types/`
folder of the new SDK download into `.fablex/types/`.

Docs: https://fablex.dev/tutorials/first-lua-mod/
