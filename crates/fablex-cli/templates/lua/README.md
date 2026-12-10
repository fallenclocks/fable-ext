# __NAME__

A FableExt Lua mod.

| Do this | Command |
| --- | --- |
| Run it in the mock game | `fablex run .` |
| Edit with hot reload | `fablex run . --watch` |
| Check it before release | `fablex check ..` |
| Package it for Nexus | `fablex pack . --fomod` |

Your code is in `scripts/init.lua`. Open this folder in VS Code with the **Lua** extension
(by sumneko) for autocomplete; the API types live in `.fablex/types/fablex_api.lua`.
After updating FableExt, refresh them with `fablex codegen --out-dir .fablex/types`.

Docs: https://fable-ext-docs.pages.dev/tutorials/first-lua-mod/
