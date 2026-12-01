//! Values: copies of overlay types in Lua (`_bms_value` wrappers, mutable math results, see view.lua), which Rust reads
//! from their bytes by their value type index. Mutable values given to calls as copies are written back after the call.

use std::{
    any::TypeId,
    cell::{Cell, RefCell},
    os::raw::c_int,
    sync::{Mutex, PoisonError},
};

use bevy_mod_scripting_bindings::{
    ReflectReference, ScriptValue, error::InteropError, native::ReturnSink,
};
use bevy_mod_scripting_ffi::{FfiField, ReflectFfiField, declarations};
use bevy_mod_scripting_world::ThreadWorldContainer;
use bevy_reflect::{CreateTypeData, Reflect};
use mlua::{Lua, Table, ffi};

use super::{overlay_named, string_at};
use crate::native::{LuaReturn, Ready, run};

/// The types of values Lua made so far, by index, see [`value_type_index`].
static VALUE_TYPES: Mutex<Vec<(TypeId, ReflectFfiField)>> = Mutex::new(Vec::new());

/// The index of the overlay type `type_id` among the value types.
fn value_type_index(type_id: TypeId, overlay: ReflectFfiField) -> usize {
    let mut types = VALUE_TYPES.lock().unwrap_or_else(PoisonError::into_inner);
    match types.iter().position(|(of, _)| *of == type_id) {
        Some(index) => index,
        None => {
            types.push((type_id, overlay));
            types.len() - 1
        }
    }
}

/// The value type of `T` for view.lua: `{ declarations, name, index }`.
pub(super) fn value_description<T: Reflect + Copy + FfiField>(lua: &Lua) -> mlua::Result<Table> {
    let decls = declarations(&[T::C_DECL]).map_err(mlua::Error::external)?;
    let description = lua.create_table()?;
    description.set(
        "declarations",
        lua.create_sequence_from(decls.iter().map(|decl| [decl.name, decl.cdef]))?,
    )?;
    description.set("name", T::C_DECL.name)?;
    let overlay = <ReflectFfiField as CreateTypeData<T>>::create_type_data(());
    description.set("index", value_type_index(TypeId::of::<T>(), overlay))?;
    Ok(description)
}

/// `overlay_value_index(name)` for view.lua: the value type index of the type with the overlay `name`, or nothing.
pub(super) unsafe extern "C-unwind" fn overlay_value_index(l: *mut ffi::lua_State) -> c_int {
    unsafe {
        run(l, || {
            let world = ThreadWorldContainer::try_get_context()?.world;
            Ok(
                match string_at(l, 1).and_then(|name| overlay_named(&world, &name)) {
                    Some((type_id, overlay)) => {
                        Ready::Integer(value_type_index(type_id, overlay) as i64)
                    }
                    None => Ready::Nothing,
                },
            )
        })
    }
}

/// `value_reference(index, address)` for view.lua: a reference to an allocated copy of the value at `address`, of the
/// value type at `index`. Only called by view.lua, with a live value of that type.
pub(super) unsafe extern "C-unwind" fn value_reference(l: *mut ffi::lua_State) -> c_int {
    unsafe {
        run(l, || {
            let (reference, _) = allocated_value(
                ffi::lua_tonumber(l, 1) as usize,
                ffi::lua_tonumber(l, 2) as usize,
            )?;
            let mut ret = LuaReturn::new();
            ret.script_value(ScriptValue::Reference(reference))?;
            ret.prepare(l)
        })
    }
}

/// A reference to an allocated copy of the value at `address`, of the value type at `index`, and the value's size.
///
/// # Safety
/// `address` holds a value of that type, alive during the call (view.lua passes the values it made).
pub(super) unsafe fn allocated_value(
    index: usize,
    address: usize,
) -> Result<(ReflectReference, usize), InteropError> {
    let overlay = VALUE_TYPES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(index)
        .map(|(_, overlay)| *overlay)
        .ok_or_else(|| InteropError::str("not a value type"))?;
    // Safety: promised by the caller
    let copy = unsafe { (overlay.read_value)(address as *const u8) };
    Ok((ReflectReference::new_allocated_boxed(copy), overlay.size))
}

/// A mutable value given to a call as a reference to a copy: `(address, size, copy)`.
type Copied = (usize, usize, ReflectReference);

thread_local! {
    /// The mutable values given to the running calls as copies, written back when their call ends.
    static COPIED: RefCell<Vec<Copied>> = const { RefCell::new(Vec::new()) };
    /// The number of running calls.
    static CALLS: Cell<usize> = const { Cell::new(0) };
}

/// [`allocated_value`] of a mutable value: written back once the running call ends, see [`WriteBack`].
///
/// # Safety
/// As [`allocated_value`], and the value stays alive until the call ends (it's an argument on the call's stack).
pub(super) unsafe fn copied_value(index: usize, address: usize) -> Option<ReflectReference> {
    // Safety: promised by the caller
    let (reference, size) = unsafe { allocated_value(index, address) }.ok()?;
    if CALLS.get() > 0 {
        COPIED.with_borrow_mut(|copied| copied.push((address, size, reference.clone())));
    }
    Some(reference)
}

/// Writes the mutable values given to a call as copies back once the call ends, see [`WriteBack::begin`].
pub(crate) struct WriteBack(usize);

impl WriteBack {
    /// Marks the start of a call: mutable values given to it as arguments are copies, changed by functions taking them
    /// mutably, written back when the returned value is dropped (while the arguments are still on the stack).
    pub(crate) fn begin() -> Self {
        CALLS.set(CALLS.get() + 1);
        WriteBack(COPIED.with_borrow(Vec::len))
    }
}

impl Drop for WriteBack {
    fn drop(&mut self) {
        CALLS.set(CALLS.get() - 1);
        let copied = COPIED.with_borrow_mut(|copied| copied.split_off(self.0.min(copied.len())));
        let Ok(context) = ThreadWorldContainer::try_get_context() else {
            return;
        };
        for (address, size, copy) in copied {
            let _ = copy.with_reflect(context.world.clone(), |value| {
                // Safety: the copy is a `Box` of the value's type (see `ReflectFfiField::read_value`), `size` bytes,
                // written to the mutable value it was made from, alive on the call's stack
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        value as *const dyn bevy_reflect::PartialReflect as *const u8,
                        address as *mut u8,
                        size,
                    )
                }
            });
        }
    }
}
