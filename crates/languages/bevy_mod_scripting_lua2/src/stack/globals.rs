//! Building the global table of scripts. Lua's own global table (`lua` below) is only read, scripts never see it.

use std::ffi::c_int;

use mlua_sys::*;

use super::{
    functions::{lua_load_source, lua_pairs_of_references, lua_set_metatable_without_gc},
    table::{lua_raw_get_field, lua_raw_set_field},
};
use crate::globals::{Access, Rule, SAFE_OS};

/// `[-0, +0, m]` Opens Lua's libraries, and replaces the global table with one holding only what `rules` allow. Fails with
/// the name of a rule Lua has no global for, leaving Lua's own globals in place: the state can't be used for scripts then.
///
/// # Safety
/// See [`stack`](super). `state` is new.
pub(crate) unsafe fn lua_install_globals(
    state: *mut lua_State,
    rules: &[Rule],
) -> Result<(), &str> {
    // SAFETY: promised by the caller
    unsafe {
        luaL_openlibs(state);
        lua_pushglobaltable(state); // lua
        let lua = lua_gettop(state);
        lua_createtable(state, 0, 0); // lua script
        let script = lua_gettop(state);

        lua_pushvalue(state, script); // lua script script
        lua_raw_set_field(state, script, "_G"); // lua script
        for (name, access) in rules {
            let kind = lua_raw_get_field(state, lua, name); // lua script value
            if kind == LUA_TNIL {
                lua_pop(state, 3); //
                return Err(name);
            }
            if let Access::Deny = access {
                lua_pop(state, 1); // lua script
                lua_pushnil(state); // lua script nil
            }
            lua_raw_set_field(state, script, name); // lua script
        }
        // only for scripts, Lua's own table keeps the originals
        lua_wrap_field(state, script, "load", lua_load_source);
        lua_wrap_field(state, script, "loadstring", lua_load_source);
        lua_wrap_field(state, script, "setmetatable", lua_set_metatable_without_gc);
        if cfg!(any(
            feature = "lua51",
            feature = "luau",
            all(feature = "luajit", not(feature = "luajit52"))
        )) {
            lua_wrap_field(state, script, "pairs", lua_pairs_of_references);
        }
        lua_keep_fields(state, script, "os", SAFE_OS);

        // before 5.2, each thread has a global table, new ones get that of the thread making them
        #[cfg(any(feature = "lua51", feature = "luajit", feature = "luau"))]
        lua_replace(state, LUA_GLOBALSINDEX); // lua
        #[cfg(any(feature = "lua52", feature = "lua53", feature = "lua54"))]
        lua_rawseti(state, LUA_REGISTRYINDEX, LUA_RIDX_GLOBALS); // lua
        lua_pop(state, 1); //
        Ok(())
    }
}

/// `[-1, +0, m]` Pops a value, and stores it in the global `name` of scripts.
///
/// ```text
/// Stack: .. value  ->  ..
/// ```
///
/// # Safety
/// See [`stack`](super). There is a value on top.
pub(crate) unsafe fn lua_set_script_global(state: *mut lua_State, name: &str) {
    // SAFETY: promised by the caller
    unsafe {
        lua_pushglobaltable(state); // value script
        lua_insert(state, -2); // script value
        lua_raw_set_field(state, -2, name); // script
        lua_pop(state, 1); //
    }
}

/// `[-0, +0, m]` Replaces `table[name]` with `wrapper`, which gets the old value as its first upvalue. Does nothing if there is
/// no old value.
///
/// # Safety
/// See [`stack`](super). There is a table at the index `table`, and `wrapper` can be called with `table[name]` as its first
/// upvalue.
unsafe fn lua_wrap_field(state: *mut lua_State, table: c_int, name: &str, wrapper: lua_CFunction) {
    // SAFETY: promised by the caller
    unsafe {
        let table = lua_absindex(state, table);
        if lua_raw_get_field(state, table, name) == LUA_TNIL {
            // nil
            lua_pop(state, 1); //
            return;
        }
        // old
        lua_pushcclosure(state, wrapper, 1); // wrapper
        lua_raw_set_field(state, table, name); //
    }
}

/// `[-0, +0, m]` Replaces the library `table[name]` with one which only has `fields`. Does nothing if there is no such library.
///
/// # Safety
/// See [`stack`](super). There is a table at the index `table`.
unsafe fn lua_keep_fields(state: *mut lua_State, table: c_int, name: &str, fields: &[&str]) {
    // SAFETY: promised by the caller
    unsafe {
        let table = lua_absindex(state, table);
        if lua_raw_get_field(state, table, name) != LUA_TTABLE {
            // not a table
            lua_pop(state, 1); //
            return;
        }
        // library
        lua_createtable(state, 0, 0); // library kept
        for field in fields {
            lua_raw_get_field(state, -2, field); // library kept value
            lua_raw_set_field(state, -2, field); // library kept
        }
        lua_raw_set_field(state, table, name); // library
        lua_pop(state, 1); //
    }
}
