# Your first FableExt mod (Linux x64 SDK)

Extract the entire Linux SDK tarball into a new folder. Open a terminal there, beside `fablex` and `fablex-mock`. Keep them together. This Lua exercise uses the headless mock game and needs no compiler, network connection or global CLI installation.

## Light a campfire with Lua

**Create and run.** Run this block once. It creates a fresh project beside the SDK and runs 120 simulated frames.

```bash
demo="../Campfire-$(date +%s)"
mods="$demo/mods"
project="$mods/campfire"
./fablex new campfire --lang lua --dir "$mods"
./fablex check "$mods"
./fablex run "$project" --frames 120 --expect 'Hello from campfire!'
echo "$project/scripts/init.lua"
```

Look for `Hello from campfire!`, `The world is ready.` and `PASS`.

**Edit and package.** Open `$project/scripts/init.lua` in your editor. Inside `on_world_ready`, replace `fablex.log.info("The world is ready.")` with `fablex.log.info("The fire is lit.")` and save.

```bash
./fablex run "$project" --frames 120 --expect 'The fire is lit.'
./fablex pack "$project" --out "$demo/campfire.zip"
```

For live reload while editing, run `./fablex run "$project" --watch` and press Ctrl+C when finished.

## Create a Rust mod

Install stable Rust (`rustup`). From the extracted SDK folder, run:

```bash
sdk="$PWD"
./fablex new demo --lang rust --sdk-path "$sdk" --dir ..
cd ../demo
cargo check --all-targets
```

The generated manifest points directly to this SDK. Keep the SDK in place or update the dependency path in your mod's `Cargo.toml` if you move it. Cargo may download public Rust dependencies on first use. Cross-compiling Windows `.dll` plugins requires the `x86_64-pc-windows-msvc` or `x86_64-pc-windows-gnu` target.

## Create a C++ mod

From the extracted SDK folder, run `./fablex new ember --lang cpp --dir ..` and follow `../ember/README.md`. The generated project includes the C and C++ headers from `sdk-types/`.

## Try the examples

Run these from the extracted SDK folder. Keep `examples` and `crates` together. Each Rust example creates its own `Cargo.lock` on first build.

```bash
cargo test --manifest-path examples/first-rust-mod/Cargo.toml
cargo test --manifest-path examples/hero-morph-unlocker/Cargo.toml
cargo test --manifest-path examples/market-day/Cargo.toml
./fablex run examples/first-lua-mod --frames 120
```

See `examples/first-cpp-mod` and `sdk-types/` for C++. The Rust SDK and ABI crates are MIT licensed; the bridge API is MPL-2.0. See `LICENSE-MIT` and `LICENSE-MPL-2.0`.
