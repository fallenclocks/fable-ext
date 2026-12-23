//! Opens Lua's `debug` library for the host, without giving it to the scripts in the VM.
//!
//! `mlua` has no safe way to read a local variable, so this is a crate of its own: the one
//! `unsafe` block that needs stays out of `fablex-script`, which forbids `unsafe`.

#![deny(missing_docs)]

use mlua::{ffi, Lua, Result, Table};

/// The `debug` library of `lua`, as a new table that nothing in the VM refers to.
///
/// With it a script could reach into other functions and leave its sandbox. Never put the
/// table, or a function from it, where a script can get at it.
///
/// # Errors
/// When Lua runs out of memory.
pub fn open_debug_library(lua: &Lua) -> Result<Table> {
    // SAFETY: runs in protected mode, so an error does not unwind through Rust. Calling
    // `luaopen_debug` directly pushes one new table, and unlike `luaL_requiref` puts it neither
    // in `package.loaded` nor in a global. `exec_raw` makes sure of the stack space.
    #[allow(unsafe_code)]
    unsafe {
        lua.exec_raw((), |state| {
            ffi::lua_pushcfunction(state, ffi::luaopen_debug);
            ffi::lua_call(state, 0, 1);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mlua::{Function, Value};

    #[test]
    fn scripts_cannot_see_the_library() {
        let lua = Lua::new();
        let debug = open_debug_library(&lua).unwrap();
        assert!(debug.get::<Function>("getlocal").is_ok());
        let seen: Value = lua
            .load("return debug or package.loaded.debug")
            .eval()
            .unwrap();
        assert!(seen.is_nil());
    }
}
