//! What all userdata scripts can hold have in common. Lua only knows that they are userdata, so their metatables are marked with
//! what is in them.

use std::{
    ffi::{c_int, c_void},
    mem,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
};

use bevy_mod_scripting_bindings::{InteropError, ScriptSchema, TypeIndex};
use mlua_sys::*;

use super::{
    table::{lua_raw_set_field, lua_reserve},
    value::{LuaValue, lua_push},
};
use crate::vm::outside_script;

/// The address of `of` as a key scripts can't have, unique as statics don't overlap. Its value is never read.
pub(super) fn address_key(of: &'static u8) -> *const c_void {
    ptr::from_ref(of).cast()
}

/// `[-0, +1, m]` Pushes a new metatable, marked with `mark`. Lua's own errors call its values `name`.
///
/// ```text
/// Stack: ..  ->  .. metatable
/// ```
///
/// # Safety
/// See [`stack`](super). No script is running (see `VmData::in_script`). Userdata with this metatable must hold what
/// [`lua_to_userdata`] is asked for with the same mark.
pub(super) unsafe fn lua_push_marked_metatable(
    state: *mut lua_State,
    mark: &'static u8,
    name: &str,
) -> Result<(), InteropError> {
    // SAFETY: promised by the caller
    unsafe {
        lua_createtable(state, 0, 0); // metatable
        lua_pushboolean(state, 1); // metatable true
        lua_rawsetp(state, -2, address_key(mark)); // metatable
        lua_push(state, LuaValue::String(name))?; // metatable name
        lua_raw_set_field(state, -2, "__name"); // metatable
        // what `getmetatable` returns, scripts could change the real one
        lua_pushboolean(state, 0); // metatable false
        lua_raw_set_field(state, -2, "__metatable"); // metatable
    }
    Ok(())
}

/// `[-0, +0, -]` What is in the userdata at `index`, if its metatable is marked with `mark`. Valid while it is on the stack.
///
/// # Safety
/// See [`stack`](super), but there may be no free slots. There is a value at `index`, and `T` is what userdata with this mark
/// hold.
pub(super) unsafe fn lua_to_userdata<T>(
    state: *mut lua_State,
    index: c_int,
    mark: &'static u8,
) -> Result<Option<*const T>, InteropError> {
    // SAFETY: promised by the caller. Scripts can't reach marked metatables, so only our userdata have one
    unsafe {
        lua_reserve(state, 2)?;
        let value = lua_touserdata(state, index).cast::<T>();
        if lua_getmetatable(state, index) == 0 {
            return Ok(None);
        }
        // metatable
        let is_marked = lua_rawgetp(state, -1, address_key(mark)) != LUA_TNIL; // metatable mark
        lua_pop(state, 2); //
        Ok(is_marked.then_some(value.cast_const()))
    }
}

/// `[-1, +0, -]` The finaliser of userdata holding a `T`.
///
/// ```text
/// Stack: userdata  ->
/// ```
///
/// # Safety
/// Only called by Lua, once per userdata, which holds a `T`.
pub(super) unsafe extern "C-unwind" fn lua_drop_userdata<T>(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, nothing uses the userdata after this
    unsafe {
        let value = lua_touserdata(state, 1).cast::<T>();
        outside_script(state, |_| {
            // panics can't unwind through Lua, and dropping what they carry can panic again
            if let Err(panic) = catch_unwind(AssertUnwindSafe(|| ptr::drop_in_place(value))) {
                mem::forget(panic);
            }
        });
    }
    0
}

/// The name of a type, for errors.
pub(super) fn type_name(
    schema: &ScriptSchema,
    type_index: TypeIndex,
) -> Result<&str, InteropError> {
    schema
        .schema
        .type_table(type_index)
        .and_then(|table| schema.schema.symbols().name_of(table.type_name))
        .ok_or(InteropError::NoTypeTable("a type passed to Lua"))
}
