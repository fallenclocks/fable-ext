# Hero Morph Unlocker (`hero-morph-unlocker`)

A small native plugin in Rust. It implements `fablex_sdk::FablexPlugin` and exports `fablex_plugin_entry` with `export_fablex_plugin!`.

## Run the unit tests

The tests use `MockEngineBridge`, so they run on Linux and Windows without the game:

```bash
cargo test --manifest-path examples/hero-morph-unlocker/Cargo.toml
```

## Build the Windows DLL (`plugins/hero_morph_unlocker.dll`)

Build a release DLL:

```bash
cargo build --release --manifest-path examples/hero-morph-unlocker/Cargo.toml
```

Copy the compiled `hero_morph_unlocker.dll` into `examples/hero-morph-unlocker/plugins/hero_morph_unlocker.dll` and add `"plugins/hero_morph_unlocker.dll"` to `manifest.json` under `tiers.plugins`:

```json
"tiers": {
  "plugins": [
    "plugins/hero_morph_unlocker.dll"
  ]
}
```

Then check and package it with `fablex`:

```bash
fablex check examples
fablex pack examples/hero-morph-unlocker --fomod --out hero-morph-unlocker.zip
```
