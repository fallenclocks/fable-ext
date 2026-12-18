# __NAME__

A FableExt native plugin in Rust.

| Do this | Command |
| --- | --- |
| Build | `cargo build` |
| Run it in the mock game | `fablex run .` |
| Try it in Fable | Put the DLL in `plugins/`, then `fablex dev --game "<Fable folder>"` |
| Unit tests | `cargo test` |
| Release build for players | `cargo build --release`, then copy `target/release/__CRATE__.dll` to `plugins/` |
| Package it for Nexus | `fablex pack . --fomod` |

Your code is in `src/lib.rs`. `fablex run` finds the plugin in `plugins/`, `target/debug` or
`target/release`, so you never copy files while developing.

Docs: https://fablex.dev/tutorials/first-rust-mod/
