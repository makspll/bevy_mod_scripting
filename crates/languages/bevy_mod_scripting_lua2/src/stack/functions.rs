//! Functions called by Lua. Their stack only has their arguments, starting at 1, and they return how many values on top are
//! their results. Lua removes the rest.

use std::ffi::c_int;

use mlua_sys::*;

use super::{call::lua_call_wrapped, table::lua_raw_get_field};

/// `[-(0..4), +(1|2), e]` Lua's `load`, always with the mode "t". Bytecode is an error: Lua doesn't verify it, so it can break
/// memory safety.
///
/// ```text
/// Stack: chunk [name [mode [env]]]  ->  function
///                                   ->  nil error
/// ```
///
/// # Safety
/// Only called by Lua, with Lua's `load` as the first upvalue.
pub(crate) unsafe extern "C-unwind" fn lua_load_source(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, and nothing here needs dropping
    unsafe {
        if lua_gettop(state) < 3 {
            // not more than 3: a nil `env` isn't the same as none
            lua_settop(state, 3); // chunk name mode
        }
        lua_pushstring(state, c"t".as_ptr()); // chunk name mode [env] "t"
        lua_replace(state, 3); // chunk name "t" [env]
        lua_call_wrapped(state)
    }
}

/// `[-2, +1, e]` Lua's `setmetatable`, but `__gc` is an error. Lua runs finalisers at any allocation, so also in the middle of
/// Rust functions. Adding `__gc` to the metatable afterwards does nothing.
///
/// ```text
/// Stack: table metatable  ->  table
/// ```
///
/// # Safety
/// Only called by Lua, with Lua's `setmetatable` as the first upvalue.
pub(crate) unsafe extern "C-unwind" fn lua_set_metatable_without_gc(
    state: *mut lua_State,
) -> c_int {
    // SAFETY: promised by the caller, and nothing here needs dropping
    unsafe {
        if lua_type(state, 2) == LUA_TTABLE {
            // table metatable finaliser
            if lua_raw_get_field(state, 2, "__gc") != LUA_TNIL {
                return luaL_error(state, c"metatables with '__gc' are not supported".as_ptr());
            }
            lua_pop(state, 1); // table metatable
        }
        lua_call_wrapped(state)
    }
}
