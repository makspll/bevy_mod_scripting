//! References: userdata owning a [`ReflectReference`], which say where a value is in the world. Their fields are read and written
//! there each time.
//!
//! All references to values of one type share a metatable, made the first time one is pushed:
//!
//! ```text
//! v ─metatable─> { __index = lua_index_reference, __newindex = lua_set_reference_field, __gc, operators .. }
//!                              │ upvalue
//!                              └─> { length = function, clone = function, .. }
//! ```
//!
//! `__index` is a function and not the table of methods, as in [`types`](super::types): fields need the reference, which Lua
//! doesn't pass on to a fallback of the table.

use std::{ffi::c_int, ptr};

use bevy_mod_scripting_bindings::{
    Frame, Indexed, InteropError, LookupOn, ReflectReference, TypeIndex, WorldExtensions, index,
};
use bevy_mod_scripting_world::ThreadWorldContainer;
use mlua_sys::*;

use super::{
    functions::lua_run,
    operators::lua_set_operators,
    table::{lua_raw_set_field, lua_reserve},
    types::lua_push_members,
    userdata::{
        address_key, lua_drop_userdata, lua_push_marked_metatable, lua_to_userdata, type_name,
    },
    value::{StackSink, lua_with_value},
};

/// Its address is the key of the table of all metatables made so far in the registry, and marks them.
static REFERENCES: u8 = 0;

/// Lua aligns userdata for its own numbers and pointers
const _: () = assert!(align_of::<ReflectReference>() <= align_of::<lua_Integer>());

/// `[-0, +0, m]` Adds the table [`lua_push_reference`] needs to the registry.
///
/// # Safety
/// See [`stack`](super).
pub(crate) unsafe fn lua_add_references(state: *mut lua_State) {
    // SAFETY: promised by the caller
    unsafe {
        lua_createtable(state, 0, 0); // metatables
        lua_rawsetp(state, LUA_REGISTRYINDEX, address_key(&REFERENCES)); //
    }
}

/// `[-0, +1, -]` Pushes a reference, or nothing if that fails. The first one to a type needs the world, for its methods.
///
/// ```text
/// Stack: ..  ->  .. reference
/// ```
///
/// # Safety
/// See [`stack`](super), but there may be no free slots. No script is running (see `VmData::in_script`).
pub(super) unsafe fn lua_push_reference(
    state: *mut lua_State,
    reference: ReflectReference,
) -> Result<(), InteropError> {
    let type_index = reference.place().end_type();
    // SAFETY: promised by the caller. Userdata is aligned for a reference, and its finaliser drops it
    unsafe {
        lua_reserve(state, 4)?;
        lua_rawgetp(state, LUA_REGISTRYINDEX, address_key(&REFERENCES)); // metatables
        let metatables = lua_gettop(state);
        if lua_rawgeti(state, metatables, type_index.0.into()) == LUA_TNIL {
            // metatables nil
            lua_pop(state, 1); // metatables
            if let Err(error) = lua_push_reference_metatable(state, type_index) {
                lua_settop(state, metatables - 1); //
                return Err(error);
            }
            // metatables metatable
            lua_pushvalue(state, -1); // metatables metatable metatable
            lua_rawseti(state, metatables, type_index.0.into()); // metatables metatable
        }
        let userdata = lua_newuserdatauv(state, size_of::<ReflectReference>(), 0); // metatables metatable reference
        ptr::write(userdata.cast(), reference);
        lua_replace(state, metatables); // reference metatable
        lua_setmetatable(state, -2); // reference
    }
    Ok(())
}

/// `[-0, +1, -]` Pushes a new metatable for references to values of a type. If that fails, part of it may be left on the stack.
///
/// ```text
/// Stack: ..  ->  .. metatable
/// ```
///
/// # Safety
/// As [`lua_push_reference`].
unsafe fn lua_push_reference_metatable(
    state: *mut lua_State,
    type_index: TypeIndex,
) -> Result<(), InteropError> {
    let world = ThreadWorldContainer::try_get_context()?.world;
    let schema = world.script_schema()?;
    let on = LookupOn::Value(type_index);
    // SAFETY: promised by the caller
    unsafe {
        lua_reserve(state, 5)?;
        lua_push_marked_metatable(state, &REFERENCES, type_name(&schema, type_index)?)?; // metatable
        lua_pushcfunction(state, lua_drop_userdata::<ReflectReference>); // metatable function
        lua_raw_set_field(state, -2, "__gc"); // metatable
        lua_push_members(state, &schema, on)?; // metatable methods
        lua_pushcclosure(state, lua_index_reference, 1); // metatable function
        lua_raw_set_field(state, -2, "__index"); // metatable
        lua_pushcfunction(state, lua_set_reference_field); // metatable function
        lua_raw_set_field(state, -2, "__newindex"); // metatable
        lua_set_operators(state, &schema, on)
    }
}

/// `[-0, +0, -]` The reference at `index`, `None` if there is another value. Valid while it is on the stack.
///
/// # Safety
/// See [`stack`](super), but there may be no free slots. There is a value at `index`.
pub(super) unsafe fn lua_to_reference(
    state: *mut lua_State,
    index: c_int,
) -> Result<Option<*const ReflectReference>, InteropError> {
    // SAFETY: promised by the caller, `lua_push_reference` marks userdata holding a reference
    unsafe { lua_to_userdata(state, index, &REFERENCES) }
}

/// `[-2, +1, e]` `v.name` or `v[key]`: a method, which are in the first upvalue, else a field or element, read from the world.
///
/// ```text
/// Stack: reference key  ->  value
/// ```
///
/// # Safety
/// Only called by Lua, as the `__index` of a reference.
unsafe extern "C-unwind" fn lua_index_reference(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller. The reference is on the stack until this returns
    unsafe {
        lua_pushvalue(state, 2); // reference key key
        if lua_rawget(state, lua_upvalueindex(1)) != LUA_TNIL {
            // reference key method
            return 1;
        }
        // reference key nil
        let reference = &*lua_touserdata(state, 1).cast::<ReflectReference>();
        lua_run(state, |frame| {
            let field = lua_find_field(state, frame, reference)?;
            let mut sink = StackSink::new(state);
            frame.reprs()?.get(frame, &field, &mut sink)?;
            sink.finish()
        })
    }
}

/// `[-3, +0, e]` `v.name = value` or `v[key] = value`: writes a field or element in the world.
///
/// ```text
/// Stack: reference key value  ->
/// ```
///
/// # Safety
/// Only called by Lua, as the `__newindex` of a reference.
unsafe extern "C-unwind" fn lua_set_reference_field(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller. The reference is on the stack until this returns
    unsafe {
        let reference = &*lua_touserdata(state, 1).cast::<ReflectReference>();
        lua_run(state, |frame| {
            let field = lua_find_field(state, frame, reference)?;
            let reprs = frame.reprs()?;
            lua_with_value(state, 3, &mut |value| reprs.set(frame, &field, value))?;
            Ok(0)
        })
    }
}

/// `[-0, +0, -]` The field or element of `reference` whose key is at index 2.
///
/// # Safety
/// See [`stack`](super). There is a value at index 2, and no script is running (see `VmData::in_script`).
unsafe fn lua_find_field(
    state: *mut lua_State,
    frame: &Frame<'_>,
    reference: &ReflectReference,
) -> Result<ReflectReference, InteropError> {
    let mut field = None;
    // SAFETY: promised by the caller
    unsafe {
        lua_with_value(state, 2, &mut |key| {
            field = Some(match index(frame, reference, key)? {
                Indexed::Value(field) => field,
                Indexed::Function(_) => {
                    return Err(InteropError::str("a method can't be assigned to"));
                }
            });
            Ok(())
        })?;
    }
    field.ok_or(InteropError::str("the key wasn't read"))
}
