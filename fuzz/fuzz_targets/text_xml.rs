#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(file) = fablex_bxml::TextXml::parse(data) {
        let unchanged = file.patched(&file.to_data_document());
        assert_eq!(unchanged.as_deref(), Ok(data));
    }
});
