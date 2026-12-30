//! Functions called by Lua, and Lua functions called by Rust.
//!
//! The stack of a function called by Lua only has its arguments, starting at 1, and it returns how many values on top are its
//! results. Lua removes the rest.

#[cfg(any(feature = "lua52", feature = "lua53"))]
use std::ptr;
use std::{
    ffi::{c_int, c_void},
    mem,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};

use bevy_mod_scripting_asset::Language;
use bevy_mod_scripting_bindings::{ArgFunction, Args, Callable, Frame, InteropError, Sink};
use mlua_sys::*;

#[cfg(any(feature = "lua52", feature = "lua53"))]
use super::table::FINALISER_SLOTS;
#[cfg(feature = "lua51")]
use super::userdata::address_key;
use super::{
    call::{lua_call_script, lua_call_wrapped, lua_pop_error},
    operators::PAIRS_FIELD,
    table::{lua_raw_get_field, lua_reserve},
    userdata::{lua_push_userdata, lua_set_finaliser},
    value::{StackArgs, StackSink, lua_push_arg, lua_with_value},
};
use crate::{
    function::LuaFunction,
    vm::{VmData, outside_script},
};

/// `[-0, +1, m]` Pushes `callable`: a function of this VM as itself, any other as a function owning and calling it.
///
/// ```text
/// Stack: ..  ->  .. function
/// ```
///
/// # Safety
/// See [`stack`](super). There is a free slot, and no script is running (see `VmData::in_script`).
pub(super) unsafe fn lua_push_callable(
    state: *mut lua_State,
    callable: Arc<dyn Callable>,
) -> Result<(), InteropError> {
    // SAFETY: promised by the caller. Userdata is aligned for pointers, and `lua_drop_callable` drops what is written to it
    unsafe {
        if let Some(function) = LuaFunction::of(&*callable)
            && function.is_from(VmData::of(state).shared())
        {
            lua_rawgeti(state, LUA_REGISTRYINDEX, function.key().into()); // function
            return Ok(());
        }
        lua_push_owned_callable(state, callable)?; // userdata
        lua_pushcclosure(state, lua_call_callable, 1); // function
        Ok(())
    }
}

/// `[-0, +1, m]` Pushes a userdata owning `callable`, for functions having it as an upvalue. Scripts must not get it.
///
/// ```text
/// Stack: ..  ->  .. userdata
/// ```
///
/// # Safety
/// See [`stack`](super), but there may be no free slots. No script is running (see `VmData::in_script`).
pub(super) unsafe fn lua_push_owned_callable(
    state: *mut lua_State,
    callable: Arc<dyn Callable>,
) -> Result<(), InteropError> {
    // SAFETY: promised by the caller
    unsafe {
        lua_reserve(state, 2)?;
        lua_push_userdata(state, callable); // userdata
        lua_rawgetp(
            state,
            LUA_REGISTRYINDEX,
            (&raw const CALLABLE_METATABLE).cast(),
        ); // userdata metatable
        lua_setmetatable(state, -2); // userdata
        Ok(())
    }
}

/// Its address is the key of the metatable of callables in the registry.
static CALLABLE_METATABLE: u8 = 0;

/// `[-0, +0, m]` Adds the metatable [`lua_push_owned_callable`] needs to the registry.
///
/// # Safety
/// See [`stack`](super).
pub(crate) unsafe fn lua_add_callable_metatable(state: *mut lua_State) {
    // SAFETY: promised by the caller
    unsafe {
        lua_createtable(state, 0, 1); // metatable
        lua_set_finaliser::<Arc<dyn Callable>>(state); // metatable
        lua_rawsetp(
            state,
            LUA_REGISTRYINDEX,
            (&raw const CALLABLE_METATABLE).cast(),
        ); //
    }
}

/// `[-?, +?, e]` Calls the [`Callable`] its first upvalue owns, see [`lua_call_owned`].
///
/// ```text
/// Stack: arguments..  ->  results..
/// ```
///
/// # Safety
/// Only called by Lua, as a function made by [`lua_push_callable`].
unsafe extern "C-unwind" fn lua_call_callable(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller
    unsafe { lua_call_owned(state, lua_touserdata(state, lua_upvalueindex(1))) }
}

/// `[-0, +?, e]` Calls the [`Callable`] in a userdata with everything on the stack, and returns the number of results. If that
/// fails or panics, raises an error.
///
/// ```text
/// Stack: arguments..  ->  arguments.. results..
/// ```
///
/// # Safety
/// See [`stack`](super). The running function was called by Lua. `userdata` is one of [`lua_push_owned_callable`], which isn't
/// collected while this runs.
pub(super) unsafe fn lua_call_owned(state: *mut lua_State, userdata: *const c_void) -> c_int {
    // SAFETY: promised by the caller
    unsafe {
        let callable = &**userdata.cast::<Arc<dyn Callable>>();
        lua_run(state, |frame| lua_call_with_stack(state, callable, frame))
    }
}

/// `[-0, +?, e]` Runs the Rust code of a function called by Lua, which pushes its results and returns how many. If that fails or
/// panics, raises a string saying where in the script and why.
///
/// ```text
/// Stack: ..  ->  .. results..
/// ```
///
/// # Safety
/// See [`stack`](super). The running function was called by Lua. `run` doesn't raise Lua errors, and has nothing to drop.
pub(super) unsafe fn lua_run(
    state: *mut lua_State,
    run: impl FnOnce(&Frame<'_>) -> Result<c_int, InteropError>,
) -> c_int {
    // SAFETY: promised by the caller. Everything which needs dropping is dropped when `lua_try` returns, before the error is
    // raised
    unsafe {
        lua_check_finaliser_depth(state);
        match outside_script(state, |frame| lua_try(state, frame, run)) {
            Some(results) => results,
            None => lua_error(state),
        }
    }
}

/// `[-0, +0, e]` Raises "C stack overflow" or "stack overflow" if Lua couldn't call a finaliser from the running function.
///
/// Lua 5.1 to 5.3 allow 200 nested calls from C. Any allocation can collect garbage and call a finaliser, and if that is the
/// 200th call, its error comes out of the allocation, over the Rust code which made it. Calling an empty function first is just as
/// deep, but there is nothing to skip yet. The other versions don't raise errors of finalisers.
///
/// In 5.2 and 5.3 that also happens if the finaliser doesn't fit on the stack, see [`FINALISER_SLOTS`].
///
/// # Safety
/// See [`stack`](super). The running function was called by Lua, and the caller has nothing to drop.
#[inline]
pub(super) unsafe fn lua_check_finaliser_depth(_state: *mut lua_State) {
    // SAFETY: promised by the caller, functions called by Lua start with free slots
    #[cfg(any(feature = "lua51", feature = "lua52", feature = "lua53"))]
    unsafe {
        // above the slots the function can use without reserving them
        #[cfg(any(feature = "lua52", feature = "lua53"))]
        luaL_checkstack(_state, LUA_MINSTACK + FINALISER_SLOTS, ptr::null());
        #[cfg(feature = "lua51")]
        lua_rawgetp(_state, LUA_REGISTRYINDEX, address_key(&EMPTY)); // function
        #[cfg(not(feature = "lua51"))]
        lua_pushcfunction(_state, lua_do_nothing); // function
        lua_call(_state, 0, 0); //
    }
}

/// `[-0, +0, -]` For [`lua_check_finaliser_depth`].
///
/// # Safety
/// Always safe.
#[cfg(any(feature = "lua51", feature = "lua52", feature = "lua53"))]
unsafe extern "C-unwind" fn lua_do_nothing(_: *mut lua_State) -> c_int {
    0
}

/// Its address is the key of [`lua_do_nothing`] in the registry, as pushing it from Rust would allocate for each call in Lua 5.1.
#[cfg(feature = "lua51")]
static EMPTY: u8 = 0;

/// `[-0, +0, m]` Adds the function [`lua_check_finaliser_depth`] needs to the registry.
///
/// # Safety
/// See [`stack`](super).
#[cfg(feature = "lua51")]
pub(crate) unsafe fn lua_add_empty_function(state: *mut lua_State) {
    // SAFETY: promised by the caller
    unsafe {
        lua_pushcfunction(state, lua_do_nothing); // function
        lua_rawsetp(state, LUA_REGISTRYINDEX, address_key(&EMPTY)); //
    }
}

/// `[-?, +?, -]` Runs `run`, and returns the number of results it pushed, or `None` after replacing the stack with the error.
///
/// ```text
/// Stack: ..  ->  .. results..  (Some)
///            ->  error         (None)
/// ```
///
/// # Safety
/// See [`stack`](super). The running function was called by Lua, and no script is running (see `VmData::in_script`).
unsafe fn lua_try(
    state: *mut lua_State,
    frame: Option<&Frame<'_>>,
    run: impl FnOnce(&Frame<'_>) -> Result<c_int, InteropError>,
) -> Option<c_int> {
    // SAFETY: promised by the caller
    unsafe {
        // panics can't unwind through Lua. Making the message is inside, as it can run code of the error's type
        let called = catch_unwind(AssertUnwindSafe(|| {
            frame
                .ok_or(InteropError::str("no script is running"))
                .and_then(run)
                .map_err(|error| error.to_string())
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
                let message = format!("panicked: {reason}");
                // dropping what it carries can panic again
                mem::forget(panic);
                message
            }
        };
        lua_settop(state, 0); //
        luaL_where(state, 1); // "script.lua:1: ", or "" if not called by a script
        lua_push_called_name(state); // where name
        lua_pushlstring(state, message.as_ptr().cast(), message.len()); // where name message
        lua_concat(state, 3); // error
        None
    }
}

/// `[-0, +1, m]` Pushes what the script called the running function, like `"add: "`. That is the name of the variable or field it
/// was in, so `""` if there is none: for `pcall(add)`, `pcall` is the caller.
///
/// ```text
/// Stack: ..  ->  .. name
/// ```
///
/// # Safety
/// See [`stack`](super). The running function was called by Lua.
unsafe fn lua_push_called_name(state: *mut lua_State) {
    // SAFETY: promised by the caller. The name is valid while the function runs, if there is one
    unsafe {
        let mut info = mem::zeroed::<lua_Debug>();
        #[cfg(feature = "luau")]
        let found = lua_getinfo(state, 0, c"n".as_ptr(), &mut info) != 0;
        #[cfg(not(feature = "luau"))]
        let found = lua_getstack(state, 0, &mut info) != 0
            && lua_getinfo(state, c"n".as_ptr(), &mut info) != 0;
        if found && !info.name.is_null() {
            lua_pushstring(state, info.name); // name
            lua_pushstring(state, c": ".as_ptr()); // name ": "
            lua_concat(state, 2); // name
        } else {
            lua_pushstring(state, c"".as_ptr()); // ""
        }
    }
}

/// `[-0, +?, -]` Calls `callable` with everything on the stack, pushes its results and returns how many. If it fails, some
/// results may be left on the stack.
///
/// ```text
/// Stack: arguments..  ->  arguments.. results..
/// ```
///
/// # Safety
/// See [`stack`](super). No script is running (see `VmData::in_script`).
#[inline(always)] // 5% of the instructions of a call
unsafe fn lua_call_with_stack(
    state: *mut lua_State,
    callable: &dyn Callable,
    frame: &Frame<'_>,
) -> Result<c_int, InteropError> {
    // SAFETY: promised by the caller, results are pushed above the arguments
    let (args, mut sink) = unsafe { (StackArgs::new(state), StackSink::new(state)) };
    callable.call(frame, &args, &mut sink)?;
    sink.finish()
}

/// A Lua function lent to Rust.
pub(super) struct StackFunction {
    state: *mut lua_State,
    /// Absolute
    index: c_int,
}

impl StackFunction {
    /// `[-0, +0, -]` The function at `index`.
    ///
    /// # Safety
    /// See [`stack`](super). There is a function at `index`, which stays there while this is used. No script is running (see
    /// `VmData::in_script`), but the VM is entered.
    pub(super) unsafe fn new(state: *mut lua_State, index: c_int) -> Self {
        Self {
            state,
            // SAFETY: promised by the caller
            index: unsafe { lua_absindex(state, index) },
        }
    }
}

impl ArgFunction for StackFunction {
    fn call(
        &self,
        frame: &Frame<'_>,
        args: &dyn Args,
        sink: &mut dyn Sink,
    ) -> Result<(), InteropError> {
        // SAFETY: promised in `new`
        unsafe {
            lua_reserve(self.state, 1)?;
            lua_pushvalue(self.state, self.index); // function
            lua_call_value(self.state, frame, args, LUA_MULTRET, sink) //
        }
    }

    fn retain(&self) -> Arc<dyn Callable> {
        // SAFETY: promised in `new`
        let (data, key) = unsafe {
            // the first `luaL_ref` of a VM pushes two more values
            let key = if lua_checkstack(self.state, 3) != 0 {
                lua_pushvalue(self.state, self.index); // function
                luaL_ref(self.state, LUA_REGISTRYINDEX) //
            } else {
                LUA_REFNIL // calling it fails, as it does for nil
            };
            (VmData::of(self.state), key)
        };
        Arc::new(LuaFunction::new(data, key))
    }
}

/// `[-0, +0, -]` Calls the function kept as `key` in the registry, see [`lua_call_value`].
///
/// # Safety
/// As [`lua_call_value`]. The key is one of a function.
pub(crate) unsafe fn lua_call_kept(
    state: *mut lua_State,
    key: c_int,
    frame: &Frame<'_>,
    args: &dyn Args,
    results: c_int,
    sink: &mut dyn Sink,
) -> Result<(), InteropError> {
    // SAFETY: promised by the caller
    unsafe {
        lua_reserve(state, 1)?;
        lua_rawgeti(state, LUA_REGISTRYINDEX, key.into()); // function
        lua_call_value(state, frame, args, results, sink) //
    }
}

/// `[-1, +0, -]` Pops a function, calls it with `args`, and writes its first `results` results into `sink` (all for
/// `LUA_MULTRET`): several as a tuple. The functions it calls get the world and schema of `frame`, the one of its caller.
///
/// ```text
/// Stack: .. function  ->  ..
/// ```
///
/// # Safety
/// See [`stack`](super). There is a function on top. The VM is entered, but no script is running (see `VmData::in_script`).
unsafe fn lua_call_value(
    state: *mut lua_State,
    frame: &Frame<'_>,
    args: &dyn Args,
    results: c_int,
    sink: &mut dyn Sink,
) -> Result<(), InteropError> {
    let lua_frame;
    let frame = match frame.language() {
        Language::Lua => frame,
        // called from another language, which can count differently
        _ => {
            lua_frame = frame.clone().with_language(Language::Lua);
            &lua_frame
        }
    };
    // SAFETY: promised by the caller
    unsafe {
        let first = lua_gettop(state);
        if let Err(error) = VmData::of(state).check_call() {
            lua_settop(state, first - 1); //
            return Err(error);
        }
        for index in 0..args.len() {
            // function args..
            if let Err(error) = args.with_arg(index, &mut |arg| lua_push_arg(state, arg)) {
                lua_settop(state, first - 1); //
                return Err(error);
            }
        }
        let len = lua_gettop(state) - first;
        let status = VmData::of(state).run_in_frame(frame, || lua_call_script(state, len, results));
        if status != LUA_OK {
            // error
            return Err(InteropError::string(lua_pop_error(state))); //
        }
        // results..
        let len = lua_gettop(state) - first + 1;
        // Lua may have left no room above them
        let written = lua_reserve(state, LUA_MINSTACK).and_then(|()| match len {
            0 => {
                sink.unit();
                Ok(())
            }
            1 => lua_with_value(state, first, &mut |arg| arg.write(sink)),
            _ => {
                let mut index = first;
                sink.multiple(len as usize, &mut |list| {
                    while index < first + len {
                        list.push(&mut |sink| {
                            lua_with_value(state, index, &mut |arg| arg.write(sink))
                        })?;
                        index += 1;
                    }
                    Ok(())
                })
            }
        });
        // `sink` may have pushed something above
        for _ in 0..len {
            lua_remove(state, first);
        }
        written
    }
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
#[cfg(not(feature = "lua51"))]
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

/// `[-(1|2), +(1|2), e]` Lua 5.1's `loadstring`, also used for its `load`, which takes a function. Bytecode is an error: Lua
/// doesn't verify it, so it can break memory safety. This doesn't use Lua's own, as there is no mode to forbid it with.
///
/// ```text
/// Stack: chunk [name]  ->  function
///                      ->  nil error
/// ```
///
/// # Safety
/// Only called by Lua.
#[cfg(feature = "lua51")]
pub(crate) unsafe extern "C-unwind" fn lua_load_source(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, and nothing here needs dropping. The strings stay on the stack
    unsafe {
        if lua_type(state, 1) != LUA_TSTRING {
            return luaL_error(state, c"only strings can be loaded".as_ptr());
        }
        let mut len = 0;
        let chunk = lua_tolstring(state, 1, &mut len);
        let name = match lua_type(state, 2) {
            LUA_TSTRING => lua_tostring(state, 2),
            _ => chunk,
        };
        if luaL_loadbufferx(state, chunk, len, name, c"t".as_ptr()) == LUA_OK {
            return 1; // .. function
        }
        // .. error
        lua_pushnil(state); // .. error nil
        lua_insert(state, -2); // .. nil error
        2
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
#[allow(
    unreachable_code,
    clippy::diverging_sub_expression,
    reason = "`luaL_error` returns `!` for Luau"
)]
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

/// `[-1, +3, e]` Lua's `pairs`, for the versions where it only takes tables: also iterates over references.
///
/// ```text
/// Stack: value  ->  next state control
/// ```
///
/// # Safety
/// Only called by Lua, with Lua's `pairs` as the first upvalue.
pub(crate) unsafe extern "C-unwind" fn lua_pairs_of_references(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, and nothing here needs dropping
    unsafe {
        if lua_type(state, 1) == LUA_TUSERDATA && lua_getmetatable(state, 1) != 0 {
            // value metatable
            if lua_raw_get_field(state, -1, PAIRS_FIELD) != LUA_TNIL {
                // value metatable iter
                lua_pushvalue(state, 1); // value metatable iter value
                lua_call(state, 1, 3); // value metatable next state control
                return 3;
            }
            lua_pop(state, 2); // value
        }
        // here, as Lua's own error would say this function called it instead of the script
        luaL_checktype(state, 1, LUA_TTABLE);
        lua_call_wrapped(state)
    }
}
