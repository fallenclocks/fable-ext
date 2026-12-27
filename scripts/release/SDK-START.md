# Your first FableExt mod

Extract the entire Windows SDK ZIP into a new folder. Open PowerShell 7 there, beside `fablex.exe` and `fablex-mock.exe`. Keep them together. This Lua exercise uses the mock game and needs no compiler, network connection or global CLI installation.

> **Optional global CLI:** Run `.\Add-To-Path.ps1` once (and open a new terminal) if you want `fablex` on your User `PATH` from any folder. Run `.\Add-To-Path.ps1 -Remove` to undo it.

## Light a campfire with Lua

**Create and run.** Paste this block once. It creates a fresh project beside the SDK and runs 120 simulated frames. Keep this window open.

```powershell
$demo = Join-Path (Get-Location).Path ('..\Campfire-' + [guid]::NewGuid().ToString('N').Substring(0,8))
$mods = Join-Path $demo 'mods'
$project = Join-Path $mods 'campfire'
.\fablex.exe new campfire --lang lua --dir $mods
if ($LASTEXITCODE) { throw 'Could not create the project' }
.\fablex.exe check $mods
if ($LASTEXITCODE) { throw 'Check the diagnostics above' }
.\fablex.exe run $project --frames 120 --expect 'Hello from campfire!'
if ($LASTEXITCODE) { throw 'Check the mock run above' }
Join-Path $project 'scripts\init.lua'
```

Look for `Hello from campfire!`, `The world is ready.` and `PASS`. The last line gives the path to your script.

**Edit and package.** Open that file in a text editor. Inside `on_world_ready`, replace `fablex.log.info("The world is ready.")` with the following line and save.

```lua
fablex.log.info("The fire is lit.")
```

```powershell
.\fablex.exe run $project --frames 120 --expect 'The fire is lit.'
if ($LASTEXITCODE) { throw 'Check your edit and save the script' }
$zip = Join-Path $demo 'campfire.zip'
.\fablex.exe pack $project --out $zip
if ($LASTEXITCODE) { throw 'Check the packaging diagnostics above' }
Get-Item -LiteralPath $zip | Select-Object -ExpandProperty FullName
```

**Verify your ZIP.** Look for `The fire is lit.` and `PASS`. Open the printed archive in File Explorer. Check that `campfire/manifest.json` is present and `campfire/scripts/init.lua` contains your new message. Continue editing the original project. For live reload, run `.\fablex.exe run $project --watch` and press Ctrl+C when finished.

## Create a Rust mod

Install stable Rust for x64 MSVC, Visual Studio C++ Build Tools and the Windows SDK. From the extracted SDK folder in PowerShell, run

```powershell
$sdk = (Get-Location).Path
.\fablex.exe new demo --lang rust --sdk-path $sdk --dir ..
if ($LASTEXITCODE) { throw 'Choose a fresh project folder' }
Set-Location -LiteralPath ..\demo -ErrorAction Stop
cargo build --release
```

The generated manifest points directly to this SDK. Keep the SDK in place or update the dependency path in your mod's `Cargo.toml` if you move it. Cargo may download public Rust dependencies on first use. Follow your generated README to stage the plugin for packaging.

## Create a C++ mod

Install CMake and Visual Studio C++ Build Tools. From the extracted SDK folder, run `.\fablex.exe new ember --lang cpp --dir ..`. Follow `..\ember\README.md` to build, test and stage the DLL. The generated project includes the C and C++ headers.

## Try the examples

Run these from the extracted SDK folder. Keep `examples` and `crates` together. Each Rust example creates its own Cargo.lock on first build. The hero morph example uses the experimental APIs and a mock bridge for tests.

```powershell
cargo test --manifest-path examples/first-rust-mod/Cargo.toml
cargo test --manifest-path examples/hero-morph-unlocker/Cargo.toml
cargo test --manifest-path examples/market-day/Cargo.toml
.\fablex.exe run examples/first-lua-mod --frames 120
```

See `examples/first-cpp-mod` and the headers under `sdk-types` for C++. The Rust SDK and ABI crates are MIT licensed. The bridge API is MPL-2.0. See `LICENSE-MIT` and `LICENSE-MPL-2.0`.
