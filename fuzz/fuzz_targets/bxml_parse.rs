#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(doc) = forzatech_formats::BxmlDocument::from_bytes(data) {
        if let Ok(reencoded) = doc.to_bytes() {
            let _ = forzatech_formats::BxmlDocument::from_bytes(&reencoded);
        }
    }
});
