//! Verifies that `fablex_sdk::export_fablex_plugin!` compiles cleanly under
//! `#![deny(missing_docs)]`, `#![deny(unsafe_code)]`, and `#![deny(unsafe_op_in_unsafe_fn)]`
//! with zero extra imports.

#![deny(missing_docs)]
#![deny(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

/// Minimal plugin exercising the 1-argument `Default` form of `export_fablex_plugin!`
/// (including optional trailing comma support).
#[derive(Debug, Default)]
pub struct HygieneSamplePlugin;

impl fablex_sdk::FablexPlugin for HygieneSamplePlugin {
    fn mod_id(&self) -> &str {
        "hygiene_sample"
    }
}

fablex_sdk::export_fablex_plugin!(HygieneSamplePlugin,);

#[test]
fn exported_entry_symbol_has_expected_abi_type() {
    let entry: fablex_sdk::abi::FablexPluginEntryFn = fablex_plugin_entry;
    let _ = entry;
}
