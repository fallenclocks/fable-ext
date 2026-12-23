//! Budgeted replacements for the library functions that could hold the game thread for good.
//!
//! The instruction quota only counts Lua instructions, so one call of a C function counts as
//! one, however long it runs. `table.move` over a huge range, `table.insert` into a table whose
//! `__len` returns a huge number, or `string.rep("", 2^40)` never come back, and neither does a
//! loop of `collectgarbage()` in a large mod. Finalizers (`__gc`) run without any quota.
//!
//! The wrappers are written in Lua: the common calls stay as fast as before, and a table with a
//! metatable is handled by a loop that the quota sees.

use std::sync::Arc;

use mlua::{Lua, Result as LuaResult, Value};

use crate::lua_pattern::StepBudget as _;
use crate::sandbox::QuotaState;
use crate::string_guard::QuotaBudget;

/// Moving one table element takes about a sixteenth of the time of a Lua instruction as the
/// quota counts them, so ordinary list handling stays cheap.
const ELEMENTS_PER_STEP: u64 = 16;

const WRAPPERS: &str = include_str!("library_guard.lua");

/// Replaces the functions described above in the globals of `lua`.
pub(crate) fn install_budgeted_library_functions(
    lua: &Lua,
    quota: &Arc<QuotaState>,
) -> LuaResult<()> {
    let quota = Arc::clone(quota);
    let charge = lua.create_function(move |_, elements: Value| {
        // A distance between two integers can wrap around, or be a float.
        let elements = match elements {
            Value::Integer(n) => u64::try_from(n).unwrap_or(u64::MAX),
            Value::Number(n) => n as u64,
            _ => u64::MAX,
        };
        if QuotaBudget::new(&quota).charge(elements / ELEMENTS_PER_STEP + 1) {
            Ok(())
        } else {
            Err(quota.instruction_error(" while moving table elements"))
        }
    })?;
    lua.load(WRAPPERS).set_name("=fablex").call::<()>(charge)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The wrapped list functions must do exactly what plain Lua 5.4 does.
    #[test]
    fn list_functions_match_stock_lua() {
        const SCRIPT: &str = r#"
        local out = {}
        local function show(list)
            local parts = {}
            for i = -1, 200 do
                if rawget(list, i) ~= nil then parts[#parts + 1] = i .. "=" .. tostring(rawget(list, i)) end
            end
            return table.concat(parts, ",")
        end
        local function try(what, list, f, ...)
            local got = table.pack(pcall(f, ...))
            for i = 1, got.n do got[i] = type(got[i]) == "table" and show(got[i]) or tostring(got[i]) end
            -- Messages may name a function with or without its library.
            local text = got[1] == "true" and table.concat(got, "|") or got[2]:gsub("^.-:%d+: ", ""):gsub("'%a+%.", "'")
            out[#out + 1] = what .. " -> " .. text .. " [" .. show(list) .. "]"
        end
        local proxy = { __index = function() return nil end }
        for _, size in ipairs { 0, 1, 3, 100 } do
            for _, meta in ipairs { false, proxy } do
                local function list()
                    local t = {}
                    for i = 1, size do t[i] = i end
                    return meta and setmetatable(t, meta) or t
                end
                for _, pos in ipairs { -1, 0, 1, 2, 3, 4, 5, 99, 100, 101, 102, 2.0, 1.5, "1", "2", "x", true } do
                    local t = list() try("insert " .. tostring(pos), t, table.insert, t, pos, "new")
                    t = list() try("remove " .. tostring(pos), t, table.remove, t, pos)
                    t = list() try("move " .. tostring(pos), t, table.move, t, pos, size, 2)
                    t = list() try("move to " .. tostring(pos), t, table.move, t, 1, size, pos)
                    t = list() try("move into " .. tostring(pos), t, table.move, t, 1, size, pos, {})
                end
                local t = list() try("append", t, table.insert, t, "new")
                t = list() try("pop", t, table.remove, t)
                t = list() try("pop nil", t, table.remove, t, nil)
                t = list() try("too few", t, table.insert, t)
                t = list() try("too many", t, table.insert, t, 1, 2, 3)
            end
        end
        for _, count in ipairs { -1, 0, 1, 3, 2.0, "2", "x" } do
            for _, text in ipairs { "", "ab" } do
                try("rep", {}, string.rep, text, count)
                try("rep with separator", {}, string.rep, text, count, ",")
            end
        end
        local t = {} try("setmetatable", t, setmetatable, t)
        try("setmetatable nil", t, function() return getmetatable(setmetatable(t, nil)) end)
        return table.concat(out, "\n")
    "#;
        let stock = Lua::new();
        let ours = Lua::new();
        let quota = Arc::new(QuotaState::new(&fablex_scene::LuaLimits {
            max_instructions_per_call: u64::MAX / 2,
            ..fablex_scene::LuaLimits::default()
        }));
        install_budgeted_library_functions(&ours, &quota).unwrap();
        let stock: String = stock.load(SCRIPT).eval().unwrap();
        let ours: String = ours.load(SCRIPT).eval().unwrap();
        assert!(stock.lines().count() > 700);
        for (stock, ours) in stock.lines().zip(ours.lines()) {
            assert_eq!(stock, ours);
        }
        assert_eq!(stock.lines().count(), ours.lines().count());
    }
}
