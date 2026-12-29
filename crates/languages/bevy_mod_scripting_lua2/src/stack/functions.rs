//! Functions called by Lua. Their stack only has their arguments, starting at 1, and they return how many values on top are
//! their results. Lua removes the rest.

use std::{
    ffi::c_int,
    panic::{AssertUnwindSafe, catch_unwind},
};

use bevy_mod_scripting_asset::Language;
use bevy_mod_scripting_bindings::{InteropError, RegisteredFunction, WorldExtensions};
use bevy_mod_scripting_world::ThreadWorldContainer;
use mlua_sys::*;

use super::{
    call::lua_call_wrapped,
    table::lua_raw_get_field,
    value::{StackArgs, StackSink},
};
use crate::vm::outside_script;

/// `[-0, +1, m]` Pushes a function calling `function`.
///
/// ```text
/// Stack: ..  ->  .. function
/// ```
///
/// # Safety
/// See [`stack`](super). `function` isn't moved or dropped before the state is closed.
pub(crate) unsafe fn lua_push_function(state: *mut lua_State, function: &RegisteredFunction) {
    // SAFETY: promised by the caller
    unsafe {
        lua_pushlightuserdata(state, (&raw const *function).cast_mut().cast()); // pointer
        lua_pushcclosure(state, lua_call_function, 1); // function
    }
}

/// `[-?, +?, e]` Calls the [`RegisteredFunction`] its first upvalue points to. If that fails or panics, raises a string saying
/// where in the script and why.
///
/// ```text
/// Stack: arguments..  ->  results..
/// ```
///
/// # Safety
/// Only called by Lua, as a function made by [`lua_push_function`].
unsafe extern "C-unwind" fn lua_call_function(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller. Everything which needs dropping is dropped when `lua_try_call_function` returns,
    // before the error is raised
    unsafe {
        match outside_script(state, || lua_try_call_function(state)) {
            Some(results) => results,
            None => lua_error(state),
        }
    }
}

/// `[-?, +?, -]` [`lua_call_function`], returning the number of results, or `None` after replacing the stack with the error.
///
/// ```text
/// Stack: arguments..  ->  arguments.. results..  (Some)
///                     ->  error                  (None)
/// ```
///
/// # Safety
/// As [`lua_call_function`], but no script is running (see `Memory::in_script`).
unsafe fn lua_try_call_function(state: *mut lua_State) -> Option<c_int> {
    // SAFETY: promised by the caller, the upvalue is the pointer from `lua_push_function`
    unsafe {
        let function = lua_touserdata(state, lua_upvalueindex(1)).cast::<RegisteredFunction>();
        let function = &*function;
        // panics can't unwind through Lua. Making the message is inside, as it can run code of the error's type
        let called = catch_unwind(AssertUnwindSafe(|| {
            lua_call_registered(state, function)
                .map_err(|error| format!("{}: {error}", function.name))
        }));
        let message = match called {
            Ok(Ok(results)) => return Some(results),
            Ok(Err(message)) => message,
            Err(panic) => {
                let reason = panic
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| panic.downcast_ref::<&str>().copied())
                    .unwrap_or("unknown reason");
                format!("{}: panicked: {reason}", function.name)
            }
        };
        lua_settop(state, 0); //
        luaL_where(state, 1); // "script.lua:1: ", or "" if not called by a script
        lua_pushlstring(state, message.as_ptr().cast(), message.len()); // where message
        lua_concat(state, 2); // error
        None
    }
}

/// `[-0, +?, -]` Calls `function` with everything on the stack, pushes its results and returns how many. If it fails, some
/// results may be left on the stack.
///
/// ```text
/// Stack: arguments..  ->  arguments.. results..
/// ```
///
/// # Safety
/// See [`stack`](super). No script is running (see `Memory::in_script`).
unsafe fn lua_call_registered(
    state: *mut lua_State,
    function: &RegisteredFunction,
) -> Result<c_int, InteropError> {
    let world = ThreadWorldContainer::try_get_context()?.world;
    let schema = world.script_schema()?;
    let frame = schema.frame(world.clone(), Language::Lua)?;
    // SAFETY: promised by the caller, results are pushed above the arguments
    let (args, mut sink) = unsafe { (StackArgs::new(state), StackSink::new(state)) };
    function.callable.call(&frame, &args, &mut sink)?;
    sink.finish()
}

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
