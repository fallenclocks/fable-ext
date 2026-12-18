# __NAME__

A FableExt native plugin in C++.

| Do this | Command |
| --- | --- |
| Configure (once) | `cmake -S . -B build` |
| Build | `cmake --build build` |
| Run it in the mock game | `fablex run .` |
| Try it in Fable | Put the DLL in `plugins/`, then `fablex dev --game "<Fable folder>"` |
| Release build for players | `cmake --build build --config Release`, then copy `__CRATE__.dll` to `plugins/` |
| Package it for Nexus | `fablex pack . --fomod` |

Your code is in `src/plugin.cpp`. It uses `include/fablex.hpp`, a small C++ wrapper over the
FableExt C API in `include/fablex_sdk.h`. `fablex run`
finds the plugin in `plugins/` or `build/`, so you never copy files while developing.

Docs: https://fablex.dev/tutorials/first-cpp-mod/
