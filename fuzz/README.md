# FableExt Fuzz Targets (`cargo-fuzz`)

Standalone `libfuzzer-sys` targets for security-sensitive parsers and codecs:

- `formats_inspect`: `forzatech-formats` `detect_format`, `inspect_bytes`, ZIP/minizip, modelbin, swatchbin, materialbin, shaderbin, str, slt, and DDS parsers.
- `bxml_parse`: `forzatech-formats` `BxmlDocument::from_bytes` + deterministic round-trip check on valid parses.
- `cosave_decode`: `fablex-sdk` `CoSaveStore::from_bytes` v1/v2/v3 binary container parser and CRC-32 checks.
- `patch_eval`: `fablex-scene` `PatchDocument::from_json_str` + `PatchEngine::apply_to_document`.
- `id_table`: `fablex-addrlib` `IdTable` readers (tolerant and strict) with the gameplay recipe rules, plus a round trip.

## Running locally

```bash
cargo install cargo-fuzz
cargo +nightly fuzz run formats_inspect -- -max_total_time=60
cargo +nightly fuzz run bxml_parse -- -max_total_time=60
cargo +nightly fuzz run cosave_decode -- -max_total_time=60
cargo +nightly fuzz run patch_eval -- -max_total_time=60
cargo +nightly fuzz run id_table -- -max_total_time=60
```

Fast deterministic fuzz/property tests also run on stable Rust in normal CI via `cargo test --workspace`:
- `crates/forzatech-formats/tests/fuzz_parsers.rs`
- `crates/fablex-addrlib/tests/gameplay_recipes.rs`
- `crates/fablex-sdk/tests/cosave_property.rs`
- `crates/fablex-scene/tests/patch_laws.rs`
- `crates/fablex-script/tests/sandbox_adversarial.rs`
