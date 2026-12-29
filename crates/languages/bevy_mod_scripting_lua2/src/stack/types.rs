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

use std::{
    ffi::{c_int, c_void},
    ptr,
    sync::Arc,
};

use bevy_mod_scripting_bindings::{
    Bound, FunctionId, InteropError, LookupOn, ScriptMember, ScriptSchema, WorldExtensions,
    members_on,
};
use bevy_mod_scripting_world::ThreadWorldContainer;
use mlua_sys::*;

use super::{
    table::{lua_raw_set_field, lua_reserve},
    value::{LuaValue, lua_push},
};
use crate::function::BoundFunction;

/// Its address is a key scripts can't have: in the registry it has the table of all types made so far, in a metatable it marks
/// the ones of types.
static TYPES: u8 = 0;

fn types_key() -> *const c_void {
    (&raw const TYPES).cast()
}

/// `[-0, +0, m]` Adds the table [`lua_push_type`] needs to the registry.
///
/// # Safety
/// See [`stack`](super).
pub(crate) unsafe fn lua_add_types(state: *mut lua_State) {
    // SAFETY: promised by the caller
    unsafe {
        lua_createtable(state, 0, 0); // types
        lua_rawsetp(state, LUA_REGISTRYINDEX, types_key()); //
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
    let index = match value {
        Bound::Type(type_index) => -1 - lua_Integer::from(type_index.0),
        Bound::Variant(variant) => {
            (lua_Integer::from(variant.type_index.0) << 32)
                | lua_Integer::from(variant.variant_index)
        }
    };
    // SAFETY: promised by the caller
    unsafe {
        lua_reserve(state, 3)?;
        lua_rawgetp(state, LUA_REGISTRYINDEX, types_key()); // types
        let types = lua_gettop(state);
        if lua_rawgeti(state, types, index) == LUA_TNIL {
            // types nil
            lua_pop(state, 1); // types
            if let Err(error) = lua_push_new_type(state, value) {
                lua_settop(state, types - 1); //
                return Err(error);
            }
            // types type
            lua_pushvalue(state, -1); // types type type
            lua_rawseti(state, types, index); // types type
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
    let (type_index, on) = match value {
        Bound::Type(type_index) => (type_index, LookupOn::Type(type_index)),
        Bound::Variant(variant) => (variant.type_index, LookupOn::Variant(variant)),
    };
    let type_name = schema
        .schema
        .type_table(type_index)
        .and_then(|table| schema.schema.symbols().name_of(table.type_name))
        .ok_or(InteropError::NoTypeTable("a type passed to Lua"))?;
    let name = match value {
        Bound::Type(_) => type_name.to_owned(),
        Bound::Variant(_) => format!("{type_name} variant"),
    };
    // SAFETY: promised by the caller. Userdata is aligned for a `Bound`, which has nothing to drop
    unsafe {
        lua_reserve(state, 6)?;
        let userdata = lua_newuserdatauv(state, size_of::<Bound>(), 0); // type
        ptr::write(userdata.cast(), value);

        lua_createtable(state, 0, 4); // type metatable
        lua_pushboolean(state, 1); // type metatable true
        lua_rawsetp(state, -2, types_key()); // type metatable
        lua_push(state, LuaValue::String(&name))?; // type metatable name
        lua_raw_set_field(state, -2, "__name"); // type metatable
        // what `getmetatable` returns, scripts could change the type with the real one
        lua_pushboolean(state, 0); // type metatable false
        lua_raw_set_field(state, -2, "__metatable"); // type metatable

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

/// `[-0, +1, -]` Pushes a table of the functions and variants scripts find on a type or variant. If that fails, part of it may
/// be left on the stack.
///
/// ```text
/// Stack: ..  ->  .. members
/// ```
///
/// # Safety
/// As [`lua_push_type`].
unsafe fn lua_push_members(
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
                ScriptMember::Function(id) => LuaValue::Function(callable(id)?),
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
    // SAFETY: promised by the caller. Scripts can't reach marked metatables, so only userdata of `lua_push_new_type` have one
    unsafe {
        lua_reserve(state, 2)?;
        let value = lua_touserdata(state, index).cast::<Bound>();
        if lua_getmetatable(state, index) == 0 {
            return Ok(None);
        }
        // metatable
        let is_type = lua_rawgetp(state, -1, types_key()) != LUA_TNIL; // metatable mark
        lua_pop(state, 2); //
        Ok(is_type.then(|| *value))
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
