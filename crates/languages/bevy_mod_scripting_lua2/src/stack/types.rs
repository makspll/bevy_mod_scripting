//! Types and enum variants (`Vec3`, `Option.None`): userdata only saying which one it is. A VM makes each once, the first time
//! it is pushed, so it is always equal to itself.
//!
//! Each has its own metatable, so that Lua finds its members without calling Rust:
//!
//! ```text
//! Vec3 ─metatable─> { __index = members, __name = "Vec3", .. }
//!                               │
//!                               └─> { new = function, splat = function, .. }
//!                                     └─metatable─> { __index = lua_no_member }
//! ```

use std::{ffi::c_int, ptr, sync::Arc};

use bevy_mod_scripting_bindings::{
    Bound, FunctionId, InteropError, LookupOn, ScriptMember, ScriptSchema, WorldExtensions,
    members_on,
};
use bevy_mod_scripting_world::ThreadWorldContainer;
use mlua_sys::*;

use super::{
    operators::lua_set_operators,
    table::{lua_raw_set_field, lua_reserve},
    userdata::{
        address_key, lua_push_marked_metatable, lua_push_userdata, lua_to_userdata, type_name,
    },
    value::{LuaValue, lua_push},
};
use crate::function::BoundFunction;

/// Its address is the key of the table of all types made so far in the registry, and marks their metatables.
static TYPES: u8 = 0;

/// `[-0, +0, m]` Adds the table [`lua_push_type`] needs to the registry.
///
/// # Safety
/// See [`stack`](super).
pub(crate) unsafe fn lua_add_types(state: *mut lua_State) {
    // SAFETY: promised by the caller
    unsafe {
        lua_createtable(state, 0, 0); // types
        lua_rawsetp(state, LUA_REGISTRYINDEX, address_key(&TYPES)); //
    }
}

/// `[-0, +1, -]` Pushes a type or variant, or nothing if that fails. The first time needs the world, for its members.
///
/// ```text
/// Stack: ..  ->  .. type
/// ```
///
/// # Safety
/// See [`stack`](super), but there may be no free slots. No script is running (see `VmData::in_script`).
pub(super) unsafe fn lua_push_type(
    state: *mut lua_State,
    value: Bound,
) -> Result<(), InteropError> {
    let key = match value {
        Bound::Type(type_index) => -1 - i64::from(type_index.0),
        // exact as a float, all numbers some Lua versions have: there are less than 2^21 types
        Bound::Variant(variant) => {
            (i64::from(variant.type_index.0) << 32) | i64::from(variant.variant_index)
        }
    };
    // SAFETY: promised by the caller
    unsafe {
        lua_reserve(state, 4)?;
        lua_rawgetp(state, LUA_REGISTRYINDEX, address_key(&TYPES)); // types
        let types = lua_gettop(state);
        lua_push(state, LuaValue::Integer(key))?; // types key
        if lua_rawget(state, types) == LUA_TNIL {
            // types nil
            lua_pop(state, 1); // types
            if let Err(error) = lua_push_new_type(state, value) {
                lua_settop(state, types - 1); //
                return Err(error);
            }
            // types type
            lua_push(state, LuaValue::Integer(key))?; // types type key
            lua_pushvalue(state, -2); // types type key type
            lua_rawset(state, types); // types type
        }
        lua_remove(state, types); // type
    }
    Ok(())
}

/// `[-0, +1, -]` Pushes a type or variant with a new metatable. If that fails, part of it may be left on the stack.
///
/// ```text
/// Stack: ..  ->  .. type
/// ```
///
/// # Safety
/// As [`lua_push_type`].
unsafe fn lua_push_new_type(state: *mut lua_State, value: Bound) -> Result<(), InteropError> {
    let world = ThreadWorldContainer::try_get_context()?.world;
    let schema = world.script_schema()?;
    let (on, name) = match value {
        Bound::Type(type_index) => (
            LookupOn::Type(type_index),
            type_name(&schema, type_index)?.to_owned(),
        ),
        Bound::Variant(variant) => (
            LookupOn::Variant(variant),
            format!("{} variant", type_name(&schema, variant.type_index)?),
        ),
    };
    // SAFETY: promised by the caller, a `Bound` has nothing to drop
    unsafe {
        lua_reserve(state, 6)?;
        lua_push_userdata(state, value); // type

        lua_push_marked_metatable(state, &TYPES, &name)?; // type metatable
        if let Bound::Variant(_) = value {
            // `Option.None == value`
            lua_set_operators(state, &schema, on)?;
        }
        lua_push_members(state, &schema, on)?; // type metatable members
        lua_createtable(state, 0, 1); // type metatable members fallback
        lua_push(state, LuaValue::String(&name))?; // type metatable members fallback name
        lua_pushcclosure(state, lua_no_member, 1); // type metatable members fallback function
        lua_raw_set_field(state, -2, "__index"); // type metatable members fallback
        lua_setmetatable(state, -2); // type metatable members
        lua_raw_set_field(state, -2, "__index"); // type metatable
        lua_setmetatable(state, -2); // type
    }
    Ok(())
}

/// `[-0, +1, -]` Pushes a table of the functions and variants scripts find on a type, a variant or the values of a type. If that
/// fails, part of it may be left on the stack.
///
/// ```text
/// Stack: ..  ->  .. members
/// ```
///
/// # Safety
/// As [`lua_push_type`].
pub(super) unsafe fn lua_push_members(
    state: *mut lua_State,
    schema: &ScriptSchema,
    on: LookupOn,
) -> Result<(), InteropError> {
    let callable = |id: FunctionId| {
        let function = schema.functions.get(id);
        function
            .map(|function| function.callable.clone())
            .ok_or(InteropError::str("a function of the schema is missing"))
    };
    // SAFETY: promised by the caller
    unsafe {
        lua_reserve(state, 3)?;
        lua_createtable(state, 0, 0); // members
        for (name, member) in members_on(schema, on) {
            let Some(name) = schema.schema.symbols().name_of(name) else {
                continue;
            };
            let member = match member {
                // `Shape.Rect:new{..}` passes the variant itself
                ScriptMember::Function(id)
                | ScriptMember::Shared {
                    function: id,
                    bound: Bound::Variant(_),
                } => LuaValue::Function(callable(id)?),
                // `Shape.new{..}` doesn't pass the type
                ScriptMember::Shared { function, bound } => {
                    LuaValue::Function(Arc::new(BoundFunction::new(callable(function)?, bound)))
                }
                ScriptMember::Variant(variant) => LuaValue::Type(Bound::Variant(variant)),
            };
            lua_push(state, member)?; // members member
            lua_raw_set_field(state, -2, name); // members
        }
    }
    Ok(())
}

/// `[-0, +0, -]` The type or variant at `index`, `None` if there is another value.
///
/// # Safety
/// See [`stack`](super), but there may be no free slots. There is a value at `index`.
pub(super) unsafe fn lua_to_type(
    state: *mut lua_State,
    index: c_int,
) -> Result<Option<Bound>, InteropError> {
    // SAFETY: promised by the caller, `lua_push_new_type` marks userdata holding a `Bound`
    unsafe {
        let value = lua_to_userdata::<Bound>(state, index, &TYPES)?;
        Ok(value.map(|value| *value))
    }
}

/// `[-?, +0, e]` Raises an error saying that a type, whose name is the first upvalue, has no such member.
///
/// ```text
/// Stack: members key  ->
/// ```
///
/// # Safety
/// Only called by Lua, for a key which isn't in the members of a type.
unsafe extern "C-unwind" fn lua_no_member(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, there is nothing to drop here
    unsafe {
        let key = luaL_tolstring(state, 2, ptr::null_mut()); // members key text
        let name = lua_tostring(state, lua_upvalueindex(1));
        luaL_error(state, c"no member \"%s\" on %s".as_ptr(), key, name)
    }
}
