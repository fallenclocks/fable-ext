#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = forzatech_formats::detect_format(data, None);
    let _ = forzatech_formats::inspect_bytes(data, None);
    let _ = forzatech_formats::parse_modelbin(data);
    let _ = forzatech_formats::parse_swatchbin(data, false);
    let _ = forzatech_formats::parse_swatchbin(data, true);
    let _ = forzatech_formats::parse_materialbin(data);
    let _ = forzatech_formats::parse_shaderbin(data);
    let _ = forzatech_formats::parse_zip_archive(data);
    let _ = forzatech_formats::parse_minizip(data);
    let _ = forzatech_formats::parse_str_table_summary(data);
    let _ = forzatech_formats::inspect_slt_bytes(data);
    let _ = forzatech_formats::parse_dds(data);
});
