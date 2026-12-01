//! C calls: registered functions with a C thunk ([`bevy_mod_scripting_bindings::native::CThunk`]) called by LuaJIT through the FFI, see `c_function` in
//! view.lua, and the functions of overlay types found by their C names (`overlay_function`).

use std::{any::TypeId, ffi::c_void, os::raw::c_int};

use bevy_mod_scripting_bindings::{DynamicScriptFunction, WorldExtensions, native::CType};
use bevy_mod_scripting_ffi::FfiField;
use bevy_mod_scripting_world::ThreadWorldContainer;
use mlua::{Function, LightUserData, Lua, Table, ffi};

use super::{ViewRuntime, ViewSource, declare, overlay_named, overlay_of, string_at};
use crate::{
    IntoInteropError,
    native::{Ready, native_function, run, with_raw},
};

/// The C name of a scalar type a C call takes as it is.
fn scalar_c_name(type_id: TypeId) -> Option<&'static str> {
    macro_rules! scalars {
        ($($ty:ty),*) => {$(
            if type_id == TypeId::of::<$ty>() {
                return Some(<$ty as FfiField>::C_DECL.name);
            }
        )*};
    }
    scalars!(
        f32, f64, i8, i16, i32, i64, u8, u16, u32, u64, isize, usize, bool
    );
    None
}

/// `function` as a Lua function calling its C thunk, see `c_function` in view.lua and [`bevy_mod_scripting_bindings::native::CThunk`]. `None` if it has none,
/// or one of its types is neither a scalar nor has an overlay.
pub(crate) fn c_function(
    lua: &Lua,
    function: &DynamicScriptFunction,
    slow: &Function,
) -> mlua::Result<Option<Function>> {
    let Some(thunk) = function.c_thunk() else {
        return Ok(None);
    };
    // view.lua keeps the other arguments from aliasing a changed one by copying them, two changed ones could alias
    let changed = thunk.arguments.iter();
    if changed
        .filter(|argument| matches!(argument, CType::Mut(_)))
        .count()
        > 1
    {
        return Ok(None);
    }
    let Ok(context) = ThreadWorldContainer::try_get_context() else {
        return Ok(None);
    };
    let Some(runtime) = lua.app_data_ref::<ViewRuntime>() else {
        return Ok(None);
    };
    // `{ name, scalar }`, declared in this state
    let c_type = |type_id: TypeId| -> mlua::Result<Option<Table>> {
        let (name, scalar) = match scalar_c_name(type_id) {
            Some(name) => (name, true),
            None => match overlay_of(&context.world, type_id) {
                Some(overlay) => {
                    let name = declare(lua, &runtime, ViewSource::Overlay(overlay))
                        .map_err(mlua::Error::external)?;
                    (name, false)
                }
                None => return Ok(None),
            },
        };
        let table = lua.create_table()?;
        table.set("name", name)?;
        table.set("scalar", scalar)?;
        Ok(Some(table))
    };
    // `{ kind, type, other }`
    let describe = |c_type_of: CType| -> mlua::Result<Option<Table>> {
        let (kind, first, second) = match c_type_of {
            CType::Of(type_id) => ("of", Some(type_id), None),
            CType::Mut(type_id) => ("mut", Some(type_id), None),
            CType::Either(left, right) => ("either", Some(left), Some(right)),
            CType::Optional(type_id) => ("optional", Some(type_id), None),
            CType::Nothing => ("nothing", None, None),
        };
        let table = lua.create_table()?;
        table.set("kind", kind)?;
        for (key, type_id) in [("type", first), ("other", second)] {
            if let Some(type_id) = type_id {
                let Some(described) = c_type(type_id)? else {
                    return Ok(None);
                };
                table.set(key, described)?;
            }
        }
        Ok(Some(table))
    };
    let arguments = lua.create_table()?;
    for argument in &thunk.arguments {
        let Some(described) = describe(*argument)? else {
            return Ok(None);
        };
        arguments.push(described)?;
    }
    let Some(result) = describe(thunk.result)? else {
        return Ok(None);
    };
    let call = LightUserData(thunk.call as *mut c_void);
    runtime
        .c_function
        .call((slow, call, arguments, result))
        .map(Some)
}

/// `overlay_function(name, key)` for view.lua: the registered function `key` of the type with the overlay `name`, or
/// nothing.
pub(super) unsafe extern "C-unwind" fn overlay_function(l: *mut ffi::lua_State) -> c_int {
    unsafe {
        run(l, || {
            let (Some(name), Some(key)) = (string_at(l, 1), string_at(l, 2)) else {
                return Ok(Ready::Nothing);
            };
            let world = ThreadWorldContainer::try_get_context()?.world;
            let Some((type_id, _)) = overlay_named(&world, &name) else {
                return Ok(Ready::Nothing);
            };
            let function = world
                .script_function_registry()
                .read()
                .get_function(type_id, key)
                .ok()
                .cloned();
            let Some(function) = function else {
                return Ok(Ready::Nothing);
            };
            with_raw(l, |lua, _| native_function(lua, function))
                .map(|function| Ready::Value(mlua::Value::Function(function)))
                .map_err(IntoInteropError::to_bms_error)
        })
    }
}
