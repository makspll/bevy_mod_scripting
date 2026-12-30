//! Interrupting scripts. Whether to stop one is up to [`Interrupts`](crate::interrupts::Interrupts).
//!
//! Stopping raises a memory error, by letting an allocation fail. Lua calls the message handler of `xpcall` for all others, from inside the
//! hook, where it calls no hooks: nothing could stop that handler. If the script catches the error, its next instruction raises another
//! one, until it returned to Rust. That gets the error of the callback instead.
//!
//! C functions aren't interrupted. With the feature `strict_sandbox`, those which could go on forever are restricted, see `strict`.

#[cfg(any(feature = "luajit", feature = "luau"))]
use std::ffi::c_int;
use std::{ffi::CStr, ptr};

use mlua_sys::*;

use super::errors::{error_text, lua_location};
#[cfg(not(feature = "luau"))]
use crate::interrupts::INSTRUCTIONS;
use crate::{
    interrupts::BYTES,
    vm::{VmData, keep_traceback, outside_script},
};

/// `[-0, +0, -]` Whether Lua calls [`lua_interrupt`] while scripts run. Coroutines get that from the one creating them.
///
/// # Safety
/// See [`stack`](super). `state` is the main thread, and no script is running.
#[cfg(not(feature = "luau"))]
pub(crate) unsafe fn lua_set_interrupted(state: *mut lua_State, is_interrupted: bool) {
    // SAFETY: promised by the caller
    unsafe {
        #[cfg(feature = "luajit")]
        {
            const LUAJIT_MODE_ENGINE: c_int = 0;
            const LUAJIT_MODE_ON: c_int = 0x0100;
            const LUAJIT_MODE_FLUSH: c_int = 0x0200;

            unsafe extern "C-unwind" {
                /// Of LuaJIT, `mlua-sys` doesn't have it
                fn luaJIT_setmode(state: *mut lua_State, index: c_int, mode: c_int) -> c_int;
            }

            // compiled code doesn't call hooks, so flush what there is, and don't compile more
            luaJIT_setmode(state, 0, LUAJIT_MODE_ENGINE | LUAJIT_MODE_FLUSH);
            let mode = if is_interrupted { 0 } else { LUAJIT_MODE_ON };
            luaJIT_setmode(state, 0, LUAJIT_MODE_ENGINE | mode);
        }
        match is_interrupted {
            true => lua_sethook(state, Some(lua_interrupt), LUA_MASKCOUNT, INSTRUCTIONS),
            false => lua_sethook(state, None, 0, 0),
        };
    }
}

/// `[-0, +0, -]` Whether Lua calls [`lua_interrupt`] while scripts run.
///
/// # Safety
/// See [`stack`](super).
#[cfg(feature = "luau")]
pub(crate) unsafe fn lua_set_interrupted(state: *mut lua_State, is_interrupted: bool) {
    // SAFETY: promised by the caller
    unsafe {
        (*lua_callbacks(state)).interrupt = match is_interrupted {
            true => Some(lua_interrupt),
            false => None,
        };
    }
}

/// `[-0, +0, m]` Interrupts scripts every [`INSTRUCTIONS`].
///
/// # Safety
/// Only called by Lua, as a count hook.
#[cfg(not(feature = "luau"))]
pub(crate) unsafe extern "C-unwind" fn lua_interrupt(state: *mut lua_State, _: *mut lua_Debug) {
    // SAFETY: promised by the caller, and there is nothing to drop here
    unsafe {
        let data = VmData::of(state);
        if !data.interrupts.is_set() {
            // of a coroutine from before it was removed
            lua_sethook(state, None, 0, 0);
            return;
        }
        let stops = data.interrupts.stops(data);
        // the count starts again if the script catches the error, so it could always do that in time
        let count = if stops { 1 } else { INSTRUCTIONS };
        if lua_gethookcount(state) != count {
            lua_sethook(state, Some(lua_interrupt), LUA_MASKCOUNT, count);
        }
        if stops {
            lua_raise_stopped(state);
        }
    }
}

/// `[-0, +0, m]` Interrupts scripts. Luau calls it for each loop and call, and while it matches patterns.
///
/// # Safety
/// Only called by Luau, as its interrupt callback.
#[cfg(feature = "luau")]
pub(crate) unsafe extern "C-unwind" fn lua_interrupt(state: *mut lua_State, gc_state: c_int) {
    // SAFETY: promised by the caller, and there is nothing to drop here
    unsafe {
        let data = VmData::of(state);
        // errors aren't allowed while it collects garbage
        if gc_state < 0 && data.interrupts.count_call() && data.interrupts.stops(data) {
            lua_raise_stopped(state);
        }
    }
}

/// `[-0, +0, m]` Raises the memory error of a stopped script. The first time, keeps where it was.
///
/// # Safety
/// See [`stack`](super). The callback stopped the script, and the caller has nothing to drop.
pub(super) unsafe fn lua_raise_stopped(state: *mut lua_State) {
    // SAFETY: promised by the caller
    unsafe {
        // until Rust calls the next script: errors of finalisers would come out of the allocations here
        lua_gc(state, LUA_GCSTOP, 0);
        outside_script(state, |_| {
            VmData::of(state).interrupts.stop(|error| {
                // C functions have no lines
                error.location = (0..5).find_map(|level| lua_location(state, level));
                // the message handler does this for other errors
                keep_traceback(error_text(error), false, || {
                    luaL_traceback(state, state, ptr::null(), 0); // traceback
                    let traceback = CStr::from_ptr(lua_tostring(state, -1));
                    let traceback = traceback.to_string_lossy().into_owned();
                    lua_pop(state, 1); //
                    traceback
                });
            });
        });
        // fails, see `Interrupts::fails`. Large, as Luau has memory left for small ones
        lua_newuserdata(state, BYTES);
    }
}

/// `[-0, +0, m]` Raises the memory error of a stopped script again, if it is one. For LuaJIT's `load`: it catches those of the function
/// it reads the code from, but leaves hooks turned off if that was in one. Catching this one turns them on.
///
/// # Safety
/// See [`stack`](super). The running function was called by Lua, and the caller has nothing to drop.
#[cfg(feature = "luajit")]
pub(super) unsafe fn lua_check_stopped(state: *mut lua_State) {
    // SAFETY: promised by the caller
    unsafe {
        if VmData::of(state).interrupts.error().is_some() {
            lua_raise_stopped(state);
        }
    }
}
