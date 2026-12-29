//! Running code, and its errors.

use std::{
    ffi::{CStr, c_int},
    slice,
};

use bevy_mod_scripting_bindings::{Args, InteropError};
use mlua_sys::*;

use super::{table::lua_raw_get_field, value::lua_push_value};

/// `[-0, +(0|1), -]` Runs Lua source code. Returns `LUA_OK`, or the kind of error after pushing the error. Bytecode is an
/// error: Lua doesn't verify it, so it can break memory safety.
///
/// ```text
/// Stack: ..  ->  ..        (LUA_OK)
///            ->  .. error  (otherwise)
/// ```
///
/// # Safety
/// See [`stack`](super).
pub(crate) unsafe fn lua_run_source(state: *mut lua_State, name: &CStr, source: &[u8]) -> c_int {
    // SAFETY: promised by the caller, and `source` is only read while loading
    unsafe {
        let (source, len) = (source.as_ptr().cast(), source.len());
        match luaL_loadbufferx(state, source, len, name.as_ptr(), c"t".as_ptr()) {
            LUA_OK => lua_pcall(state, 0, 0, 0), // chunk  ->  (nothing) or error
            status => status,                    // error
        }
    }
}

/// `[-0, +(0|1+n), -]` Pushes the global function `name` and its `n` arguments, ready for `lua_pcall`, and returns `n`. Pushes
/// nothing if there is no such function (`None`), or an argument can't be passed to Lua.
///
/// ```text
/// Stack: ..  ->  .. function args..  (Some)
///            ->  ..                  (None or an error)
/// ```
///
/// # Safety
/// See [`stack`](super). No script is running (see `VmData::in_script`).
pub(crate) unsafe fn lua_push_call(
    state: *mut lua_State,
    name: &str,
    args: &dyn Args,
) -> Result<Option<c_int>, InteropError> {
    // SAFETY: promised by the caller
    unsafe {
        let top = lua_gettop(state);
        lua_rawgeti(state, LUA_REGISTRYINDEX, LUA_RIDX_GLOBALS); // script
        let kind = lua_raw_get_field(state, -1, name); // script function
        lua_remove(state, -2); // function
        if kind != LUA_TFUNCTION {
            lua_settop(state, top); //
            return Ok(None);
        }
        for index in 0..args.len() {
            if let Err(error) = args.with_arg(index, &mut |arg| lua_push_value(state, arg)) {
                lua_settop(state, top); //
                return Err(error);
            }
            // function args..
        }
        Ok(Some(lua_gettop(state) - top - 1))
    }
}

/// `[-1, +0, m]` Pops an error, and returns it as text.
///
/// ```text
/// Stack: .. error  ->  ..
/// ```
///
/// # Safety
/// See [`stack`](super). There is a value on top.
pub(crate) unsafe fn lua_pop_error(state: *mut lua_State) -> String {
    let mut len = 0;
    // SAFETY: promised by the caller, and the text is copied before the error is popped, which can free it
    unsafe {
        let text = lua_tolstring(state, -1, &mut len);
        let message = if text.is_null() {
            let kind = CStr::from_ptr(lua_typename(state, lua_type(state, -1)));
            format!("error is a {} value", kind.to_string_lossy())
        } else {
            String::from_utf8_lossy(slice::from_raw_parts(text.cast(), len)).into_owned()
        };
        lua_pop(state, 1);
        message
    }
}

/// `[-?, +?, e]` Calls the first upvalue of the running function with everything on its stack, and returns the number of
/// results. For wrappers, which replace a function of Lua and get it as their first upvalue.
///
/// ```text
/// Stack: arguments..  ->  results..
/// ```
///
/// # Safety
/// See [`stack`](super). The running function has a function as its first upvalue.
pub(crate) unsafe fn lua_call_wrapped(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller
    unsafe {
        let arguments = lua_gettop(state);
        lua_pushvalue(state, lua_upvalueindex(1)); // arguments.. function
        lua_insert(state, 1); // function arguments..
        lua_call(state, arguments, LUA_MULTRET); // results..
        lua_gettop(state)
    }
}
