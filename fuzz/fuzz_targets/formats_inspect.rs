#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = fablex_formats::detect_format(data, None);
    let _ = fablex_formats::inspect_bytes(data, None);
    let _ = fablex_formats::parse_modelbin(data);
    let _ = fablex_formats::parse_swatchbin(data, false);
    let _ = fablex_formats::parse_swatchbin(data, true);
    let _ = fablex_formats::parse_materialbin(data);
    let _ = fablex_formats::parse_shaderbin(data);
    let _ = fablex_formats::parse_zip_archive(data);
    let _ = fablex_formats::parse_minizip(data);
    let _ = fablex_formats::parse_str_table_summary(data);
    let _ = fablex_formats::inspect_slt_bytes(data);
    let _ = fablex_formats::parse_dds(data);
});
