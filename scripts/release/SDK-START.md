# Build a mod with the Windows SDK

Extract the entire SDK zip into a permanent folder. The examples use the Rust crates in this folder. You can build mods and use the mock game before Fable ships.

## Create a Rust mod

Install stable Rust for x64 MSVC, Visual Studio C++ Build Tools and the Windows SDK. From the extracted folder in PowerShell, run

```powershell
$sdk = (Get-Location).Path
.\fablex.exe new demo --lang rust --sdk-path $sdk --dir ..
Set-Location ..\demo
cargo build --release
```

The generated manifest points directly to this SDK. Keep the SDK in place or update the dependency path in your mod's `Cargo.toml` if you move it. Cargo may download public Rust dependencies on first use. Follow your generated README to install and test the plugin.

## Try the examples

Run these from the extracted SDK folder. Keep `examples` and `crates` together. Each example creates its own Cargo.lock on first build. The hero morph example uses the experimental APIs and a mock bridge for tests.

```powershell
cargo test --manifest-path examples/first-rust-mod/Cargo.toml
cargo test --manifest-path examples/hero-morph-unlocker/Cargo.toml
.\fablex.exe run examples/first-lua-mod
```

For C++, start with `examples/first-cpp-mod` and the headers under `sdk-types`. The Rust SDK and ABI crates are MIT licensed. The bridge API is MPL-2.0. See `LICENSE-MIT` and `LICENSE-MPL-2.0`.
