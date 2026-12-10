# Hero Morph Unlocker (`hero-morph-unlocker`)

Tier 3 native Rust C-ABI starter plugin implementing `fablex_sdk::FablexPlugin` and exporting `fablex_plugin_entry` via `export_fablex_plugin!`.

## Unit Testing (Cross-Platform via `MockEngineBridge`)

Run the standalone crate tests on Linux or Windows without launching the game:

```bash
cargo test --manifest-path examples/hero-morph-unlocker/Cargo.toml
```

## Building the Windows `cdylib` (`plugins/hero_morph_unlocker.dll`)

Compile the release DLL:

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

Then validate and package with `fablex`:

```bash
fablex check examples
fablex pack examples/hero-morph-unlocker --fomod --out hero-morph-unlocker.zip
```
