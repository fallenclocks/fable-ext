#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(store) = fablex_sdk::cosave::CoSaveStore::from_bytes(data) {
        let _ = store.to_bytes();
    }
});
