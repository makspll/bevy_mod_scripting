//! Building the global table of scripts. Lua's own global table (`lua` below) is only read, scripts never see it.

use std::ffi::c_int;

use bevy_mod_scripting_bindings::{FunctionScope, Functions};
use mlua_sys::*;

use super::{
    functions::{lua_load_source, lua_push_function, lua_set_metatable_without_gc},
    table::{lua_copy_table, lua_raw_get_field, lua_raw_set_field},
};
use crate::globals::{Access, Rule};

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
        lua_rawgeti(state, LUA_REGISTRYINDEX, LUA_RIDX_GLOBALS); // lua
        let lua = lua_gettop(state);
        lua_createtable(state, 0, 0); // lua script
        let script = lua_gettop(state);

        lua_pushvalue(state, script); // lua script script
        lua_raw_set_field(state, script, "_G"); // lua script
        for (name, access) in rules {
            if !lua_apply_rule(state, lua, script, name, *access) {
                lua_pop(state, 2); //
                return Err(name);
            }
        }
        // only for scripts, Lua's own table keeps the originals
        lua_wrap_field(state, script, "load", lua_load_source);
        lua_wrap_field(state, script, "setmetatable", lua_set_metatable_without_gc);
        lua_set_string_methods(state, script);

        lua_rawseti(state, LUA_REGISTRYINDEX, LUA_RIDX_GLOBALS); // lua
        lua_pop(state, 1); //
        Ok(())
    }
}

/// `[-0, +0, m]` Gives scripts the functions every script has as a global, like `import_namespace`.
///
/// # Safety
/// See [`stack`](super). `functions` isn't moved, changed or dropped before the state is closed.
pub(crate) unsafe fn lua_add_builtins(state: *mut lua_State, functions: &Functions) {
    // SAFETY: promised by the caller
    unsafe {
        lua_rawgeti(state, LUA_REGISTRYINDEX, LUA_RIDX_GLOBALS); // script
        for (name, id) in functions.in_scope(&FunctionScope::Builtin) {
            if let Some(function) = functions.get(id) {
                lua_push_function(state, function); // script function
                lua_raw_set_field(state, -2, name); // script
            }
        }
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

/// `[-0, +0, m]` Copies the global `name` from the table `lua` to `script`, or removes it from `script`. `name` can also be a
/// field of a library, like `os.time`. Returns false if `lua` doesn't have it.
///
/// # Safety
/// See [`stack`](super). There are tables at the absolute indices `lua` and `script`.
unsafe fn lua_apply_rule(
    state: *mut lua_State,
    lua: c_int,
    script: c_int,
    name: &str,
    access: Access,
) -> bool {
    // SAFETY: promised by the caller
    unsafe {
        let top = lua_gettop(state);
        let found = match name.split_once('.') {
            None => lua_push_global(state, lua, name), // value
            Some((library, field)) => {
                lua_raw_get_field(state, lua, library) == LUA_TTABLE // library
                    && lua_push_global(state, -1, field) // library value
            }
        };
        if found {
            match (name.split_once('.'), access) {
                (None, Access::Allow) => lua_raw_set_field(state, script, name), //
                (None, Access::Deny) => {
                    lua_pushnil(state); // value nil
                    lua_raw_set_field(state, script, name); // value
                }
                (Some((library, field)), Access::Allow) => {
                    lua_push_library(state, script, library); // .. value library
                    lua_insert(state, -2); // .. library value
                    lua_raw_set_field(state, -2, field); // .. library
                }
                (Some((library, field)), Access::Deny) => {
                    // nothing to remove if the whole library is gone
                    if lua_raw_get_field(state, script, library) == LUA_TTABLE {
                        lua_pushnil(state); // .. library nil
                        lua_raw_set_field(state, -2, field); // .. library
                    }
                }
            }
        }
        lua_settop(state, top); //
        found
    }
}

/// `[-0, +1, m]` Pushes `table[name]`, and returns false if it is nil. Tables are copied, so rules and scripts can change them
/// without changing Lua's own.
///
/// ```text
/// Stack: ..  ->  .. value
/// ```
///
/// # Safety
/// See [`stack`](super). There is a table at the index `table`.
unsafe fn lua_push_global(state: *mut lua_State, table: c_int, name: &str) -> bool {
    // SAFETY: promised by the caller
    unsafe {
        let kind = lua_raw_get_field(state, table, name); // value
        if kind == LUA_TTABLE {
            lua_copy_table(state); // copy
        }
        kind != LUA_TNIL
    }
}

/// `[-0, +1, m]` Pushes the table `script[name]`, after adding an empty one if there is none.
///
/// ```text
/// Stack: ..  ->  .. library
/// ```
///
/// # Safety
/// See [`stack`](super). There is a table at the absolute index `script`.
unsafe fn lua_push_library(state: *mut lua_State, script: c_int, name: &str) {
    // SAFETY: promised by the caller
    unsafe {
        if lua_raw_get_field(state, script, name) != LUA_TTABLE {
            // nil
            lua_pop(state, 1); //
            lua_createtable(state, 0, 0); // library
            lua_pushvalue(state, -1); // library library
            lua_raw_set_field(state, script, name); // library
        }
    }
}

/// `[-0, +0, m]` Makes methods of strings, like `("x"):rep(2)`, use the `string` of scripts instead of Lua's own.
///
/// # Safety
/// See [`stack`](super). There is a table at the absolute index `script`, and the string library is open.
unsafe fn lua_set_string_methods(state: *mut lua_State, script: c_int) {
    // SAFETY: promised by the caller, the string library gives strings a metatable
    unsafe {
        lua_pushstring(state, c"".as_ptr()); // ""
        lua_getmetatable(state, -1); // "" metatable
        lua_raw_get_field(state, script, "string"); // "" metatable string
        lua_raw_set_field(state, -2, "__index"); // "" metatable
        lua_pop(state, 2); //
    }
}
