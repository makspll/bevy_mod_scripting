//! Running code, and its errors.

use std::{
    ffi::{CStr, c_int},
    slice,
};

use mlua_sys::*;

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
