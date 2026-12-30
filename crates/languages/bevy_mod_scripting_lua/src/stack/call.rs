//! Running code, and its errors.

use std::{
    ffi::{CStr, c_int},
    ptr, slice,
};

use bevy_mod_scripting_bindings::{Args, InteropError};
use mlua_sys::*;

use super::{
    functions::lua_check_finaliser_depth, table::lua_raw_get_field, userdata::address_key,
    value::lua_push_arg,
};
use crate::vm::{VmData, keep_traceback, outside_script};

/// `[-0, +(0|1), -]` Runs Lua source code. Returns `LUA_OK`, or the kind of error after pushing the error. Bytecode is an
/// error: Lua doesn't verify it, so it can break memory safety.
///
/// ```text
/// Stack: ..  ->  ..        (LUA_OK)
///            ->  .. error  (otherwise)
/// ```
///
/// # Safety
/// See [`stack`](super). The VM is entered, but no script is running (see `VmData::in_script`).
pub(crate) unsafe fn lua_run_source(state: *mut lua_State, name: &CStr, source: &[u8]) -> c_int {
    // SAFETY: promised by the caller, and `source` is only read while loading
    unsafe {
        let (source, len) = (source.as_ptr().cast(), source.len());
        // outside of the memory limit, as nothing would catch the error
        match luaL_loadbufferx(state, source, len, name.as_ptr(), c"t".as_ptr()) {
            LUA_OK => lua_call_script(state, 0, 0), // chunk  ->  (nothing) or error
            status => status,                       // error
        }
    }
}

/// Its address is the key of [`lua_keep_traceback`] in the registry. Pushing it from Rust would allocate for each call in LuaJIT,
/// Luau and Lua 5.1.
static HANDLER: u8 = 0;

/// `[-0, +0, m]` Adds the function [`lua_call_script`] needs to the registry.
///
/// # Safety
/// See [`stack`](super).
pub(crate) unsafe fn lua_add_message_handler(state: *mut lua_State) {
    // SAFETY: promised by the caller
    unsafe {
        lua_pushcfunction(state, lua_keep_traceback); // function
        lua_rawsetp(state, LUA_REGISTRYINDEX, address_key(&HANDLER)); //
    }
}

/// Its address is the key of the text [`lua_add_error_text`] adds to the registry.
#[cfg(any(feature = "lua51", feature = "lua52", feature = "lua53"))]
static ERROR_TEXT: u8 = 0;

/// `[-0, +0, m]` Keeps the text of `LUA_ERRERR` in the registry, so that `lua_pcall` doesn't have to allocate it.
///
/// Lua 5.1 to 5.3 make it after `lua_pcall` stopped catching errors. At the memory limit of a script that would raise another one,
/// which jumps over the Rust code calling `lua_pcall`.
///
/// # Safety
/// See [`stack`](super).
#[cfg(any(feature = "lua51", feature = "lua52", feature = "lua53"))]
pub(crate) unsafe fn lua_add_error_text(state: *mut lua_State) {
    // SAFETY: promised by the caller
    unsafe {
        lua_pushstring(state, c"error in error handling".as_ptr()); // text
        lua_rawsetp(state, LUA_REGISTRYINDEX, address_key(&ERROR_TEXT)); //
    }
}

/// `[-(1+args), +(results|1), -]` Calls a function like `lua_pcall`. If it fails, keeps a traceback (see
/// [`attach_traceback`](crate::vm::attach_traceback)).
///
/// ```text
/// Stack: .. function args..  ->  .. results..  (LUA_OK)
///                            ->  .. error      (otherwise)
/// ```
///
/// # Safety
/// See [`stack`](super). There are a function and `args` arguments on top. The VM is entered, but no script is running (see
/// `VmData::in_script`).
pub(crate) unsafe fn lua_call_script(state: *mut lua_State, args: c_int, results: c_int) -> c_int {
    // SAFETY: promised by the caller
    unsafe {
        let mut handler = 0;
        // on a full stack there is just no traceback
        if lua_checkstack(state, 1) != 0 {
            handler = lua_gettop(state) - args;
            lua_rawgetp(state, LUA_REGISTRYINDEX, address_key(&HANDLER)); // function args.. handler
            lua_insert(state, handler); // handler function args..
        }
        let status = VmData::of(state).run_script(|| lua_pcall(state, args, results, handler));
        // handler results.. or handler error
        if handler != 0 {
            lua_remove(state, handler);
        }
        status
    }
}

/// `[-0, +0, -]` The message handler of [`lua_call_script`]. Lua calls it before unwinding the stack, for all errors scripts
/// don't catch themselves but running out of memory.
///
/// ```text
/// Stack: error  ->  error
/// ```
///
/// # Safety
/// Only called by Lua, as a message handler.
unsafe extern "C-unwind" fn lua_keep_traceback(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, nothing can raise an error outside of the script
    unsafe {
        lua_check_finaliser_depth(state);
        outside_script(state, |_| {
            let is_text = lua_type(state, -1) == LUA_TSTRING;
            let message = lua_error_text(state);
            keep_traceback(message, is_text, || {
                // from the function which raised the error
                luaL_traceback(state, state, ptr::null(), 1); // error traceback
                let traceback = lua_error_text(state);
                lua_pop(state, 1); // error
                traceback
            });
        });
    }
    1
}

/// `[-0, +(0|1+n), -]` Pushes the global function `name` and its `n` arguments, ready for [`lua_call_script`], and returns `n`. Pushes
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
        lua_pushglobaltable(state); // script
        let kind = lua_raw_get_field(state, -1, name); // script function
        lua_remove(state, -2); // function
        if kind != LUA_TFUNCTION {
            lua_settop(state, top); //
            return Ok(None);
        }
        for index in 0..args.len() {
            if let Err(error) = args.with_arg(index, &mut |arg| lua_push_arg(state, arg)) {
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
    // SAFETY: promised by the caller
    unsafe {
        let message = lua_error_text(state);
        lua_pop(state, 1);
        message
    }
}

/// `[-0, +0, m]` Copies the text of the error on top.
///
/// # Safety
/// See [`stack`](super). There is a value on top.
unsafe fn lua_error_text(state: *mut lua_State) -> String {
    let mut len = 0;
    // SAFETY: promised by the caller, and the text is copied while it is on the stack
    unsafe {
        let text = lua_tolstring(state, -1, &mut len);
        if text.is_null() {
            let kind = CStr::from_ptr(lua_typename(state, lua_type(state, -1)));
            format!("error is a {} value", kind.to_string_lossy())
        } else {
            String::from_utf8_lossy(slice::from_raw_parts(text.cast(), len)).into_owned()
        }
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
