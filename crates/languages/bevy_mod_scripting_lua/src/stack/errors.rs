//! Errors of Rust functions: userdata owning a [`FunctionError`], so that nothing about it is lost once it reaches Rust again, whatever
//! scripts did with it. Lua's own errors are strings, and scripts can raise any value.
//!
//! Scripts can use them like text: `tostring(err)`, `"failed: " .. err`, and as arguments of Rust functions.

use std::{
    ffi::{CStr, c_int},
    fmt::Display,
    mem,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
    sync::Arc,
};

use bevy_mod_scripting_bindings::{FunctionError, InteropError, LocationContext};
use mlua_sys::*;

use super::{
    functions::lua_check_finaliser_depth,
    table::lua_raw_set_field,
    userdata::{
        address_key, lua_push_marked_metatable, lua_push_userdata, lua_set_finaliser,
        lua_to_userdata,
    },
};
use crate::vm::outside_script;

/// Its address is the key of the metatable of errors in the registry, and marks it.
static ERRORS: u8 = 0;

/// `[-0, +0, m]` Adds the metatable [`lua_push_error`] needs to the registry.
///
/// # Safety
/// See [`stack`](super). No script is running (see `VmData::in_script`).
pub(crate) unsafe fn lua_add_errors(state: *mut lua_State) -> Result<(), InteropError> {
    // SAFETY: promised by the caller
    unsafe {
        lua_push_marked_metatable(state, &ERRORS, "error")?; // metatable
        lua_set_finaliser::<Arc<FunctionError>>(state); // metatable
        lua_pushcfunction(state, lua_error_to_string); // metatable function
        lua_raw_set_field(state, -2, "__tostring"); // metatable
        lua_pushcfunction(state, lua_concat_error); // metatable function
        lua_raw_set_field(state, -2, "__concat"); // metatable
        lua_rawsetp(state, LUA_REGISTRYINDEX, address_key(&ERRORS)); //
    }
    Ok(())
}

/// `[-0, +1, m]` Pushes `error`, to raise it.
///
/// ```text
/// Stack: ..  ->  .. error
/// ```
///
/// # Safety
/// See [`stack`](super). No script is running (see `VmData::in_script`).
pub(super) unsafe fn lua_push_error(state: *mut lua_State, error: Arc<FunctionError>) {
    // SAFETY: promised by the caller
    unsafe {
        lua_push_userdata(state, error); // error
        lua_rawgetp(state, LUA_REGISTRYINDEX, address_key(&ERRORS)); // error metatable
        lua_setmetatable(state, -2); // error
    }
}

/// `[-0, +0, -]` The error of a Rust function at `index`, `None` if there is another value.
///
/// # Safety
/// See [`stack`](super), but there may be no free slots. There is a value at `index`.
pub(super) unsafe fn lua_to_error(
    state: *mut lua_State,
    index: c_int,
) -> Option<Arc<FunctionError>> {
    // SAFETY: promised by the caller, `lua_push_error` marks userdata holding an error
    unsafe {
        let error = lua_to_userdata::<Arc<FunctionError>>(state, index, &ERRORS).ok()??;
        Some(Arc::clone(&*error))
    }
}

/// What `error` says. It can hold an error of any type, whose code can panic, which must not unwind through Lua.
pub(crate) fn error_text(error: &impl Display) -> String {
    catch_unwind(AssertUnwindSafe(|| error.to_string())).unwrap_or_else(|panic| {
        // dropping what it carries can panic again
        mem::forget(panic);
        "an error which panics when it is displayed".to_owned()
    })
}

/// `[-0, +0, -]` What the script calls the running function, and where it called it.
///
/// The name is that of the variable or field the function was in. There is neither for `pcall(add)`, as `pcall` is the caller.
///
/// # Safety
/// See [`stack`](super). The running function was called by Lua.
pub(super) unsafe fn lua_call_site(
    state: *mut lua_State,
) -> (Option<String>, Option<LocationContext>) {
    // SAFETY: promised by the caller. What `info` points to is valid while the functions run, and copied
    unsafe {
        let mut info = mem::zeroed::<lua_Debug>();
        let has_name = lua_get_info(state, 0, c"n", &mut info) && !info.name.is_null();
        let function = has_name.then(|| {
            let name = CStr::from_ptr(info.name);
            name.to_string_lossy().into_owned()
        });
        // there is no line if a C function called it
        (function, lua_location(state, 1))
    }
}

/// `[-0, +0, -]` The line which the function at `level` runs (see [`lua_get_info`]), `None` if that is a C function.
///
/// # Safety
/// See [`stack`](super).
pub(crate) unsafe fn lua_location(state: *mut lua_State, level: c_int) -> Option<LocationContext> {
    // SAFETY: promised by the caller. What `info` points to is valid while the functions run, and copied
    unsafe {
        let mut info = mem::zeroed::<lua_Debug>();
        let copy = |text| CStr::from_ptr(text).to_string_lossy().into_owned();

        let has_line = lua_get_info(state, level, c"Sl", &mut info) && info.currentline > 0;
        has_line.then(|| {
            let source = copy(info.source);
            LocationContext {
                script_name: Some(match source.strip_prefix('@') {
                    Some(name) => name.to_owned(),
                    // code a script loaded, shortened: `[string "return 1"]`
                    #[cfg(feature = "luau")]
                    None => copy(info.short_src),
                    #[cfg(not(feature = "luau"))]
                    None => copy(info.short_src.as_ptr()),
                }),
                line: info.currentline.unsigned_abs(),
                col: None,
            }
        })
    }
}

/// `[-0, +0, -]` Fills in `what` of `info` for the function at `level`: 0 is the running one, 1 its caller. Returns whether there is one.
///
/// # Safety
/// See [`stack`](super). `what` are options of `lua_getinfo`.
unsafe fn lua_get_info(
    state: *mut lua_State,
    level: c_int,
    what: &CStr,
    info: &mut lua_Debug,
) -> bool {
    // SAFETY: promised by the caller
    #[cfg(feature = "luau")]
    unsafe {
        // its options are lowercase
        let what = if what == c"Sl" { c"sl" } else { what };
        lua_getinfo(state, level, what.as_ptr(), info) != 0
    }
    // SAFETY: promised by the caller
    #[cfg(not(feature = "luau"))]
    unsafe {
        lua_getstack(state, level, info) != 0 && lua_getinfo(state, what.as_ptr(), info) != 0
    }
}

/// `[-1, +1, e]` `tostring(err)`: what it says, like `script.lua:1: add: expected 2 arguments, received 1`.
///
/// ```text
/// Stack: error  ->  text
/// ```
///
/// # Safety
/// Only called by Lua, as the `__tostring` of an error.
unsafe extern "C-unwind" fn lua_error_to_string(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, nothing can raise an error outside of the script
    unsafe {
        lua_check_finaliser_depth(state);
        outside_script(state, |_| {
            let text = lua_to_error(state, 1).map(|error| error_text(&error));
            let text = text.unwrap_or_default();
            lua_pushlstring(state, text.as_ptr().cast(), text.len()); // error text
        });
    }
    1
}

/// `[-2, +1, e]` `"failed: " .. err`, the text of both.
///
/// ```text
/// Stack: a b  ->  text
/// ```
///
/// # Safety
/// Only called by Lua, as the `__concat` of an error.
unsafe extern "C-unwind" fn lua_concat_error(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, there is nothing to drop here
    unsafe {
        luaL_tolstring(state, 1, ptr::null_mut()); // a b text
        luaL_tolstring(state, 2, ptr::null_mut()); // a b text text
        lua_concat(state, 2); // a b text
    }
    1
}
