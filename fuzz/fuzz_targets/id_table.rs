#![no_main]

use fablex_addrlib::IdTable;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        // What the runtime reads. Anything it accepts must also pass the recipe rules, or a
        // recipe would call a game function with arguments nobody checked.
        if let Ok((table, _report)) = IdTable::from_json_tolerant(text) {
            assert_eq!(table.gameplay.validate(&table.ids), Ok(()));
        }
        // What the tools read. Writing it back must not lose anything.
        if let Ok(table) = IdTable::from_json(text) {
            let again = IdTable::from_json(&table.to_json().unwrap()).unwrap();
            assert_eq!(again, table);
        }
    }
});
