# FableExt fuzz targets (`cargo-fuzz`)

Standalone `libfuzzer-sys` targets for the parsers that read untrusted files:

- `formats_inspect`: `fablex-formats` `detect_format`, `inspect_bytes`, ZIP/minizip, modelbin, swatchbin, materialbin, shaderbin, str, slt, and DDS parsers.
- `bxml_parse`: `fablex-formats` `BxmlDocument::from_bytes` + deterministic round-trip check on valid parses.
- `text_xml`: `fablex-bxml` `TextXml::parse`, and that an unchanged file is written back byte for byte.
- `cosave_decode`: `fablex-sdk` `CoSaveStore::from_bytes` v1/v2/v3 binary container parser and CRC-32 checks.
- `patch_eval`: `fablex-scene` `PatchDocument::from_json_str` + `PatchEngine::apply_to_document`.
- `id_table`: `fablex-addrlib` `IdTable` readers (tolerant and strict) with the gameplay recipe rules, plus a round trip.

## Running locally

```bash
cargo install cargo-fuzz
cargo +nightly fuzz run formats_inspect -- -max_total_time=60
cargo +nightly fuzz run bxml_parse -- -max_total_time=60
cargo +nightly fuzz run text_xml -- -max_total_time=60
cargo +nightly fuzz run cosave_decode -- -max_total_time=60
cargo +nightly fuzz run patch_eval -- -max_total_time=60
cargo +nightly fuzz run id_table -- -max_total_time=60
```

The nightly workflow (`.github/workflows/nightly.yml`) runs each target for 10 minutes and keeps
the inputs it learned from for the next night. When one fails, download the `fuzz-<target>`
artifact from that run and replay the input:

```bash
cargo +nightly fuzz run <target> path/to/crash-file
```

Shorter tests of the same kind, with fixed seeds, run on stable Rust in normal CI with `cargo test --workspace`:
- `crates/fablex-formats/tests/fuzz_parsers.rs`
- `crates/fablex-bxml/tests/text_xml.rs`
- `crates/fablex-addrlib/tests/gameplay_recipes.rs`
- `crates/fablex-sdk/tests/cosave_property.rs`
- `crates/fablex-scene/tests/patch_laws.rs`
- `crates/fablex-script/tests/sandbox_adversarial.rs`
