//! Fields and copies of tables. All raw: metamethods are ignored, so no script code runs.

use std::ffi::c_int;

use mlua_sys::*;

/// `[-0, +1, m]` Pushes `table[name]`, and returns its type (`LUA_TNIL` if there is none).
///
/// ```text
/// Stack: ..  ->  .. table[name]
/// ```
///
/// # Safety
/// See [`stack`](super). There is a table at the index `table`.
pub(crate) unsafe fn lua_raw_get_field(state: *mut lua_State, table: c_int, name: &str) -> c_int {
    // SAFETY: promised by the caller
    unsafe {
        let table = lua_absindex(state, table);
        lua_pushlstring(state, name.as_ptr().cast(), name.len()); // name
        lua_rawget(state, table) // table[name]
    }
}

/// `[-1, +0, m]` Pops a value, and stores it in `table[name]`.
///
/// ```text
/// Stack: .. value  ->  ..
/// ```
///
/// # Safety
/// See [`stack`](super). There is a table at the index `table`, and a value above it.
pub(crate) unsafe fn lua_raw_set_field(state: *mut lua_State, table: c_int, name: &str) {
    // SAFETY: promised by the caller
    unsafe {
        let table = lua_absindex(state, table);
        lua_pushlstring(state, name.as_ptr().cast(), name.len()); // value name
        lua_insert(state, -2); // name value
        lua_rawset(state, table); //
    }
}

/// `[-1, +1, m]` Replaces the table on top with a copy. Shallow: tables inside are shared, and the metatable isn't copied.
///
/// ```text
/// Stack: .. table  ->  .. copy
/// ```
///
/// # Safety
/// See [`stack`](super). There is a table on top.
pub(crate) unsafe fn lua_copy_table(state: *mut lua_State) {
    // SAFETY: promised by the caller, and `lua_next` gets the keys it returned
    unsafe {
        let table = lua_gettop(state);
        lua_createtable(state, 0, 0); // table copy
        let copy = lua_gettop(state);
        lua_pushnil(state); // table copy key
        while lua_next(state, table) != 0 {
            // table copy key value
            lua_pushvalue(state, -2); // table copy key value key
            lua_insert(state, -2); // table copy key key value
            lua_rawset(state, copy); // table copy key
        }
        // `lua_next` popped the last key: table copy
        lua_replace(state, table); // copy
    }
}
