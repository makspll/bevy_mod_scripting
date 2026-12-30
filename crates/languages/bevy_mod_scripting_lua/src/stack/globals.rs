//! The two environments of a VM: a table of globals, and the metatable of strings, which has their methods.
//!
//! - That of scripts is built from what [`LuaGlobals`](crate::LuaGlobals) allows. It is the current one, except while trusted code runs.
//! - Lua's own (`lua` below) has everything. It is kept for trusted code, see [`lua_run_unsandboxed`](super::call::lua_run_unsandboxed).
//!
//! They share functions, but no tables: scripts can replace what is in theirs, and must not get trusted code to call it.

use std::ffi::{CStr, c_int};

use bevy_mod_scripting_bindings::InteropError;
use mlua_sys::*;

#[cfg(feature = "strict_sandbox")]
use super::strict::{self, lua_restrict_library};
use super::{
    functions::{lua_load_source, lua_pairs_of_references, lua_set_metatable_without_gc},
    table::{lua_raw_get_field, lua_raw_set_field},
    userdata::address_key,
};
use crate::globals::{Access, LuaGlobals, SAFE_OS};

/// `[-0, +0, m]` Opens Lua's libraries, and replaces the global table with one holding only what `globals` allow. Fails with
/// the name of a rule Lua has no global for, leaving Lua's own globals in place: the state can't be used for scripts then.
///
/// # Safety
/// See [`stack`](super). `state` is new.
pub(crate) unsafe fn lua_install_globals(
    state: *mut lua_State,
    globals: &LuaGlobals,
) -> Result<(), &str> {
    // SAFETY: promised by the caller
    unsafe {
        luaL_openlibs(state);
        lua_pushglobaltable(state); // lua
        let lua = lua_gettop(state);
        lua_seed_random(state, lua);
        match globals.is_unrestricted {
            true => lua_copy_globals(state, lua),  // lua script
            false => lua_createtable(state, 0, 0), // lua script
        }
        let script = lua_gettop(state);

        lua_pushvalue(state, script); // lua script script
        lua_raw_set_field(state, script, "_G"); // lua script
        for (name, access) in globals.rules() {
            let kind = lua_raw_get_field(state, lua, name); // lua script value
            if kind == LUA_TNIL {
                lua_pop(state, 3); //
                return Err(name);
            }
            match access {
                Access::Deny => {
                    lua_pop(state, 1); // lua script
                    lua_pushnil(state); // lua script nil
                }
                // `require` reads its paths from the original `package`, and who has that can load anything anyway
                Access::Allow if kind == LUA_TTABLE && name != "package" => lua_copy_table(state), // lua script copy
                Access::Allow => {}
            }
            lua_raw_set_field(state, script, name); // lua script
        }
        // only for scripts, Lua's own table keeps the originals
        if !globals.is_unrestricted {
            lua_wrap_field(state, script, "load", lua_load_source);
            lua_wrap_field(state, script, "loadstring", lua_load_source);
            lua_keep_fields(state, script, "os", SAFE_OS);
        }
        lua_wrap_field(state, script, "setmetatable", lua_set_metatable_without_gc);
        if cfg!(any(
            feature = "lua51",
            feature = "luau",
            all(feature = "luajit", not(feature = "luajit52"))
        )) {
            lua_wrap_field(state, script, "pairs", lua_pairs_of_references);
        }
        #[cfg(feature = "strict_sandbox")]
        if !globals.is_unrestricted {
            if lua_raw_get_field(state, script, "table") == LUA_TTABLE {
                lua_restrict_library(state, strict::TABLE); // lua script table
            }
            lua_pop(state, 1); // lua script
        }

        lua_pushstring(state, c"".as_ptr()); // lua script ""
        lua_getmetatable(state, -1); // lua script "" strings
        lua_remove(state, -2); // lua script strings
        lua_pushvalue(state, -1); // lua script strings strings
        lua_copy_table(state); // lua script strings copy
        // the `string` of scripts. If they have none, one they only get methods of
        if lua_raw_get_field(state, script, "string") == LUA_TNIL {
            lua_pop(state, 1); // lua script strings copy
            lua_raw_get_field(state, lua, "string"); // lua script strings copy string
            lua_copy_table(state); // lua script strings copy string
        }
        #[cfg(feature = "strict_sandbox")]
        if !globals.is_unrestricted {
            lua_restrict_library(state, strict::STRING); // lua script strings copy string
        }
        lua_raw_set_field(state, -2, "__index"); // lua script strings copy

        // Scripts can be called while Lua's own metatable is the current one, `getmetatable("")` must not give it to them
        lua_pushboolean(state, 0); // lua script strings copy false
        lua_raw_set_field(state, -3, "__metatable"); // lua script strings copy
        lua_insert(state, script); // lua copy script strings
        lua_rawsetp(state, LUA_REGISTRYINDEX, address_key(&OWN_STRINGS)); // lua copy script
        lua_swap_environment(state); // lua strings lua
        lua_rawsetp(state, LUA_REGISTRYINDEX, address_key(&OWN_GLOBALS)); // lua strings
        lua_pop(state, 2); //
        Ok(())
    }
}

/// Its address is the key of Lua's own global table in the registry.
static OWN_GLOBALS: u8 = 0;

/// Its address is the key of Lua's own metatable of strings in the registry.
static OWN_STRINGS: u8 = 0;

/// `[-0, +2, -]` Pushes Lua's own environment, for [`lua_swap_environment`].
///
/// ```text
/// Stack: ..  ->  .. strings globals
/// ```
///
/// # Safety
/// See [`stack`](super). Scripts must not get it.
pub(super) unsafe fn lua_push_own_environment(state: *mut lua_State) {
    // SAFETY: promised by the caller
    unsafe {
        lua_rawgetp(state, LUA_REGISTRYINDEX, address_key(&OWN_STRINGS)); // strings
        lua_rawgetp(state, LUA_REGISTRYINDEX, address_key(&OWN_GLOBALS)); // strings globals
    }
}

/// `[-2, +2, m]` Makes the environment on top the current one, and replaces it with the one it was: the metatable of strings, and the
/// global table of code loaded from now on (and `lua_pushglobaltable`).
///
/// ```text
/// Stack: .. strings globals  ->  .. old_strings old_globals
/// ```
///
/// # Safety
/// See [`stack`](super). There are two such tables on top. No script is running (see `VmData::in_script`).
pub(super) unsafe fn lua_swap_environment(state: *mut lua_State) {
    // SAFETY: promised by the caller, and strings always have a metatable
    unsafe {
        lua_pushglobaltable(state); // strings globals old_globals
        lua_insert(state, -2); // strings old_globals globals
        // before 5.2, each thread has a global table, new ones get that of the thread making them
        #[cfg(any(feature = "lua51", feature = "luajit", feature = "luau"))]
        lua_replace(state, LUA_GLOBALSINDEX); // strings old_globals
        #[cfg(any(feature = "lua52", feature = "lua53", feature = "lua54"))]
        lua_rawseti(state, LUA_REGISTRYINDEX, LUA_RIDX_GLOBALS); // strings old_globals

        // all strings share the metatable of one
        lua_pushstring(state, c"".as_ptr()); // strings old_globals ""
        lua_getmetatable(state, -1); // strings old_globals "" old_strings
        lua_pushvalue(state, -4); // strings old_globals "" old_strings strings
        lua_setmetatable(state, -3); // strings old_globals "" old_strings
        lua_replace(state, -4); // old_strings old_globals ""
        lua_pop(state, 1); // old_strings old_globals
    }
}

/// `[-0, +1, m]` Pushes a copy of Lua's own globals, with copies of all libraries but `package`, see [`lua_install_globals`].
///
/// ```text
/// Stack: ..  ->  .. copy
/// ```
///
/// # Safety
/// See [`stack`](super). Lua's own globals are at the index `lua`, and nothing was added to them.
unsafe fn lua_copy_globals(state: *mut lua_State, lua: c_int) {
    // SAFETY: promised by the caller, so all keys are strings. `lua_next` allows assigning to fields which exist
    unsafe {
        lua_pushvalue(state, lua); // lua
        lua_copy_table(state); // copy
        let copy = lua_gettop(state);
        lua_pushnil(state); // copy nil
        while lua_next(state, copy) != 0 {
            // copy key value
            let is_package = CStr::from_ptr(lua_tostring(state, -2)) == c"package";
            if lua_type(state, -1) == LUA_TTABLE && !is_package {
                lua_copy_table(state); // copy key library
                lua_pushvalue(state, -2); // copy key library key
                lua_insert(state, -2); // copy key key library
                lua_rawset(state, copy); // copy key
            } else {
                lua_pop(state, 1); // copy key
            }
        }
        // copy
    }
}

/// `[-1, +1, m]` Replaces the table on top with a copy: the same values, without the metatable.
///
/// ```text
/// Stack: .. table  ->  .. copy
/// ```
///
/// # Safety
/// See [`stack`](super). There is a table on top.
unsafe fn lua_copy_table(state: *mut lua_State) {
    // SAFETY: promised by the caller, and `lua_next` only fails for keys which aren't in the table
    unsafe {
        lua_createtable(state, 0, 0); // table copy
        lua_pushnil(state); // table copy nil
        while lua_next(state, -3) != 0 {
            // table copy key value
            lua_pushvalue(state, -2); // table copy key value key
            lua_insert(state, -2); // table copy key key value
            lua_rawset(state, -4); // table copy key
        }
        // table copy
        lua_remove(state, -2); // copy
    }
}

/// `[-0, +0, m]` Seeds `math.random` the same in every VM, so that scripts are deterministic unless they seed it themselves. Lua 5.4 and
/// Luau use a random seed.
///
/// # Safety
/// See [`stack`](super). Lua's own globals are at the index `lua`.
unsafe fn lua_seed_random(state: *mut lua_State, lua: c_int) {
    // SAFETY: promised by the caller, `math.randomseed(0)` doesn't raise errors
    unsafe {
        lua_raw_get_field(state, lua, "math"); // math
        lua_raw_get_field(state, -1, "randomseed"); // math function
        lua_pushnumber(state, 0.0); // math function seed
        lua_call(state, 1, 0); // math
        lua_pop(state, 1); //
    }
}

/// `[-0, +1, m]` Pushes the global `name` of scripts, and returns its type (`LUA_TNIL` if there is none).
///
/// ```text
/// Stack: ..  ->  .. value
/// ```
///
/// # Safety
/// See [`stack`](super).
pub(crate) unsafe fn lua_push_script_global(state: *mut lua_State, name: &str) -> c_int {
    // SAFETY: promised by the caller
    unsafe {
        lua_pushglobaltable(state); // script
        let kind = lua_raw_get_field(state, -1, name); // script value
        lua_remove(state, -2); // value
        kind
    }
}

/// `[-1, +0, m]` Pops a value, and stores it in the global `name` of scripts. Fails if a script made its globals read-only, which only
/// Luau has.
///
/// ```text
/// Stack: .. value  ->  ..
/// ```
///
/// # Safety
/// See [`stack`](super). There is a value on top.
pub(crate) unsafe fn lua_set_script_global(
    state: *mut lua_State,
    name: &str,
) -> Result<(), InteropError> {
    // SAFETY: promised by the caller
    unsafe {
        lua_pushglobaltable(state); // value script
        #[cfg(feature = "luau")]
        if lua_getreadonly(state, -1) != 0 {
            // setting it would raise an error
            lua_pop(state, 2); //
            return Err(InteropError::str("the globals of the script are read-only"));
        }
        lua_insert(state, -2); // script value
        lua_raw_set_field(state, -2, name); // script
        lua_pop(state, 1); //
    }
    Ok(())
}

/// `[-0, +0, m]` Replaces `table[name]` with `wrapper`, which gets the old value as its first upvalue, and `table` as its second. Does
/// nothing if there is no old value.
///
/// # Safety
/// See [`stack`](super). There is a table at the index `table`, and `wrapper` can be called with `table[name]` as its first
/// upvalue.
pub(super) unsafe fn lua_wrap_field(
    state: *mut lua_State,
    table: c_int,
    name: &str,
    wrapper: lua_CFunction,
) {
    // SAFETY: promised by the caller
    unsafe {
        let table = lua_absindex(state, table);
        if lua_raw_get_field(state, table, name) == LUA_TNIL {
            // nil
            lua_pop(state, 1); //
            return;
        }
        // old
        lua_pushvalue(state, table); // old table
        lua_pushcclosure(state, wrapper, 2); // wrapper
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
