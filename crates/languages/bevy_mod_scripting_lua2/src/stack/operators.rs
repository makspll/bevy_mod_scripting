//! The operators of values and variants: `a + b`, `#v`, `pairs(v)`. Metamethods in the metatable of their type, which call the
//! type's functions (`add`, `len`, `iter`).
//!
//! Most functions are metamethods as they are. But core only passes the value they are from first, and Lua calls the metamethods
//! of `v` for `2 * v` too: [`lua_operate`] and [`lua_call_equal`] swap the operands then.

use std::{
    ffi::{c_char, c_int, c_void},
    ptr,
    sync::Arc,
};

use bevy_mod_scripting_bindings::{
    Callable, InteropError, LookupOn, ScriptMember, ScriptSchema, lookup,
};
use bevy_mod_scripting_bindings_domain::ScriptOperatorNames as Operator;
use mlua_sys::*;

use super::{
    functions::{lua_call_owned, lua_push_callable, lua_push_owned_callable},
    table::{lua_raw_get_field, lua_raw_set_field, lua_reserve},
    userdata::{NAME_FIELD, address_key},
    value::{LuaValue, lua_push},
};

/// The metamethod of `pairs(v)`. Lua 5.1, LuaJIT and Luau don't have one, there our `pairs` calls it. Luau's own is for
/// `for x in v`.
pub(super) const PAIRS_FIELD: &str = if cfg!(feature = "luau") {
    "__iter"
} else {
    "__pairs"
};

/// Metamethods which are the type's function itself. Unary ones get their operand twice, the second is ignored.
const DIRECT: [(&str, Operator); 5] = [
    ("__unm", Operator::Negation),
    ("__len", Operator::Length),
    ("__lt", Operator::LessThanComparison),
    (PAIRS_FIELD, Operator::Iteration),
    ("__tostring", Operator::DisplayPrint),
];

const ARITHMETIC: [(&str, Operator); 6] = [
    ("__add", Operator::Addition),
    ("__sub", Operator::Subtraction),
    ("__mul", Operator::Multiplication),
    ("__div", Operator::Division),
    ("__mod", Operator::Remainder),
    ("__pow", Operator::Exponentiation),
];

/// Its address is the key of a type's `eq` in its metatable, and of [`lua_call_equal`] in the registry. That is one function for
/// all types: some Lua versions only compare values whose `__eq` are the same.
static EQUAL: u8 = 0;

/// `[-0, +0, m]` Adds the function [`lua_set_operators`] needs to the registry.
///
/// # Safety
/// See [`stack`](super).
pub(crate) unsafe fn lua_add_operators(state: *mut lua_State) {
    // SAFETY: promised by the caller
    unsafe {
        lua_pushcfunction(state, lua_call_equal); // function
        lua_rawsetp(state, LUA_REGISTRYINDEX, address_key(&EQUAL)); //
    }
}

/// The function `name` of values, or of a variant, which is passed as its first argument.
fn function_of(schema: &ScriptSchema, on: LookupOn, name: &str) -> Option<Arc<dyn Callable>> {
    let (ScriptMember::Function(id) | ScriptMember::Shared { function: id, .. }) =
        lookup(schema, on, schema.symbol(name)?)?
    else {
        return None;
    };
    Some(schema.functions.get(id)?.callable.clone())
}

/// `[-0, +0, -]` Adds the operators which values of a type, or a variant, have functions for to its metatable. Arithmetic ones
/// are always added, and raise an error without a function. If this fails, something may be left on the stack.
///
/// ```text
/// Stack: .. metatable
/// ```
///
/// # Safety
/// See [`stack`](super). There is a metatable on top, and no script is running (see `VmData::in_script`).
pub(super) unsafe fn lua_set_operators(
    state: *mut lua_State,
    schema: &ScriptSchema,
    on: LookupOn,
) -> Result<(), InteropError> {
    // SAFETY: promised by the caller, the closures get the upvalues they need
    unsafe {
        lua_reserve(state, 5)?;
        let metatable = lua_gettop(state);
        for (metamethod, operator) in DIRECT {
            if let Some(function) = function_of(schema, on, operator.script_function_name()) {
                lua_push_callable(state, function)?; // metatable function
                lua_raw_set_field(state, metatable, metamethod); // metatable
            }
        }
        for (metamethod, operator) in ARITHMETIC {
            // also without any function, as Lua's own error doesn't name the missing one
            let left = operator.script_function_name();
            let right = operator.reflected_script_function_name().unwrap_or(left);
            for name in [left, right] {
                match function_of(schema, on, name) {
                    Some(function) => lua_push_owned_callable(state, function)?,
                    None => lua_push(state, LuaValue::String(name))?,
                }
            }
            // metatable left right
            lua_pushvalue(state, metatable); // metatable left right metatable
            lua_pushcclosure(state, lua_operate, 3); // metatable function
            lua_raw_set_field(state, metatable, metamethod); // metatable
        }
        if let Some(equal) = function_of(schema, on, Operator::Equality.script_function_name()) {
            lua_push_owned_callable(state, equal)?; // metatable equal
            lua_rawsetp(state, metatable, address_key(&EQUAL)); // metatable
            lua_rawgetp(state, LUA_REGISTRYINDEX, address_key(&EQUAL)); // metatable function
            lua_raw_set_field(state, metatable, "__eq"); // metatable
        }
        let less = Operator::LessThanComparison.script_function_name();
        if let Some(less) = function_of(schema, on, less) {
            lua_push_owned_callable(state, less)?; // metatable less
            lua_pushcclosure(state, lua_less_or_equal, 1); // metatable function
            lua_raw_set_field(state, metatable, "__le"); // metatable
        }
    }
    Ok(())
}

/// `[-0, +0, -]` Whether the first operand has the metatable in `upvalue`, which the running metamethod is from. Otherwise it is
/// called for the second one.
///
/// # Safety
/// See [`stack`](super). There is a value at index 1.
unsafe fn lua_is_on_left(state: *mut lua_State, upvalue: c_int) -> bool {
    // SAFETY: promised by the caller
    unsafe {
        if lua_getmetatable(state, 1) == 0 {
            return false;
        }
        // metatable
        let is_own = lua_rawequal(state, -1, lua_upvalueindex(upvalue)) != 0;
        lua_pop(state, 1); //
        is_own
    }
}

/// `[-0, +1, m]` Pushes what Lua's errors call the value at `index`, and returns it: `Vec3`, or `number`.
///
/// # Safety
/// See [`stack`](super). There is a value at `index`.
unsafe fn lua_push_name_of(state: *mut lua_State, index: c_int) -> *const c_char {
    // SAFETY: promised by the caller
    unsafe {
        if lua_getmetatable(state, index) != 0 {
            // metatable
            let kind = lua_raw_get_field(state, -1, NAME_FIELD); // metatable name
            lua_remove(state, -2); // name
            if kind == LUA_TSTRING {
                return lua_tostring(state, -1);
            }
            lua_pop(state, 1); //
        }
        lua_pushstring(state, lua_typename(state, lua_type(state, index))); // name
        lua_tostring(state, -1)
    }
}

/// `[-2, +1, e]` An arithmetic operator: calls the first upvalue with the operands, or, if the type is only on the right
/// (`2 - v`), the second one with them swapped (`rsub(v, 2)`). An upvalue is the function's name if the type doesn't have it.
///
/// ```text
/// Stack: a b  ->  result
/// ```
///
/// # Safety
/// Only called by Lua, as a metamethod made by [`lua_set_operators`].
#[allow(
    unreachable_code,
    clippy::diverging_sub_expression,
    reason = "`luaL_error` returns `!` for Luau"
)]
unsafe extern "C-unwind" fn lua_operate(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, there is nothing to drop here
    unsafe {
        let on_left = lua_is_on_left(state, 3);
        let upvalue = if on_left { 1 } else { 2 };
        // another type's value on the left decides what the operator does, swapping would give wrong results (`a - b`, matrices)
        let is_foreign = !on_left && lua_type(state, 1) == LUA_TUSERDATA;
        let missing = lua_type(state, lua_upvalueindex(upvalue)) == LUA_TSTRING;
        if is_foreign || missing {
            let left = lua_push_name_of(state, 1); // a b left
            let right = lua_push_name_of(state, 2); // a b left right
            if is_foreign {
                return luaL_error(
                    state,
                    c"this operator isn't supported between %s and %s".as_ptr(),
                    left,
                    right,
                );
            }
            return luaL_error(
                state,
                c"this operator isn't supported between %s and %s: %s has no `%s`".as_ptr(),
                left,
                right,
                if on_left { left } else { right },
                lua_tostring(state, lua_upvalueindex(upvalue)),
            );
        }
        if !on_left {
            lua_insert(state, 1); // b a
        }
        lua_call_owned(state, lua_touserdata(state, lua_upvalueindex(upvalue)))
    }
}

/// `[-2, +1, e]` `a == b`: calls the `eq` of the first operand, else that of the second one, with them swapped.
///
/// ```text
/// Stack: a b  ->  result
/// ```
///
/// # Safety
/// Only called by Lua, as a metamethod made by [`lua_set_operators`].
unsafe extern "C-unwind" fn lua_call_equal(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, so one of them has an `eq`. The operands keep their metatables, and those their `eq`.
    // There is nothing to drop here
    unsafe {
        let mut equal = lua_to_equal(state, 1);
        if equal.is_null() {
            lua_insert(state, 1); // b a
            equal = lua_to_equal(state, 1);
        }
        lua_call_owned(state, equal)
    }
}

/// `[-0, +0, -]` The userdata owning the `eq` of the value at `index`, null if it has none.
///
/// # Safety
/// See [`stack`](super). There is a value at `index`.
unsafe fn lua_to_equal(state: *mut lua_State, index: c_int) -> *const c_void {
    // SAFETY: promised by the caller
    unsafe {
        if lua_getmetatable(state, index) == 0 {
            return ptr::null();
        }
        // metatable
        lua_rawgetp(state, -1, address_key(&EQUAL)); // metatable equal
        let equal = lua_touserdata(state, -1);
        lua_pop(state, 2); //
        equal
    }
}

/// `[-2, +1, e]` `a <= b`, which is `not (b < a)`: the first upvalue is `<`.
///
/// ```text
/// Stack: a b  ->  result
/// ```
///
/// # Safety
/// Only called by Lua, as a metamethod made by [`lua_set_operators`].
unsafe extern "C-unwind" fn lua_less_or_equal(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, there is nothing to drop here
    unsafe {
        lua_insert(state, 1); // b a
        lua_call_owned(state, lua_touserdata(state, lua_upvalueindex(1))); // b a less
        let less = lua_toboolean(state, -1);
        lua_pushboolean(state, c_int::from(less == 0)); // b a less result
        1
    }
}
