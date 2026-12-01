//! LuaJIT views: components and resources with an overlay (see [`bevy_mod_scripting_ffi`]) are cdata holding their
//! address in storage, whose fields generated Lua reads and writes in place, so loops over them compile.
//!
//! ```text
//! world.get_component(e, Transform)      a component root reference is pushed as a view (`try_view`)
//! t.translation.x = 1                    Lua: epochs hold? -> store at address + offset, then mark the row changed (FFI)
//!                                        epochs changed?   -> look the component up again (FFI), then the same
//! t:rotate_y(0.1), t.translation + v     functions with a C thunk: FFI call with pointers, results are mutable copies
//!                                        (`c_function`), the view's row marked changed if the function changes it
//! tostring(t)                            anything else: the view as a reference (C), today's path
//! ```
//!
//! A view's header is immutable: its entity and component (its identity), its address, and the epochs it was made in.
//! The address is used while both epochs are unchanged: the structural one
//! ([`bevy_mod_scripting_world::view::structural_epoch`]) and this Lua state's, renewed whenever Rust enters its script
//! code ([`crate::enter_script`]). Otherwise the component is looked up again on each access (claiming access like a
//! reference would), and only a missing component is an error.
//!
//! Views are LuaJIT only: other Lua versions push references.
#![allow(unsafe_code)]

use std::{
    any::TypeId,
    borrow::Cow,
    cell::{Cell, RefCell},
    ffi::c_void,
    os::raw::c_int,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Mutex, PoisonError},
};

use bevy_ecs::{component::ComponentId, entity::Entity};
use bevy_mod_scripting_bindings::{
    DynamicScriptFunction, ReflectBase, ReflectReference, ScriptValue, WorldExtensions,
    error::InteropError,
    native::CType,
    path::ReferencePart,
    schema::{Schema, SchemaType, ScriptStruct},
};
use bevy_mod_scripting_ffi::{CDecl, FfiField, OverlayInfo, ReflectFfiField, declarations};
use bevy_mod_scripting_world::{
    ThreadWorldContainer, WorldGuard,
    view::{TICK_IS_U32, ViewBase, ViewTarget, fresh_epoch, structural_epoch},
};
use bevy_platform::collections::HashSet;
use bevy_reflect::Reflect;
use mlua::{Function, LightUserData, Lua, Table, ffi};
use std::sync::Arc;

use super::native::{Ready, key, raw_get_p, raw_set_p, run, with_raw};
use crate::IntoInteropError;

/// view.lua sets changed ticks with 4-byte stores
const _: () = TICK_IS_U32;

/// The header of every view, `bms_view_header` in Lua. Immutable once made.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct ViewHeader {
    pub(crate) structural: u64,
    pub(crate) context: u64,
    pub(crate) address: usize,
    /// null for read-only views
    pub(crate) changed_tick: usize,
    /// `Entity::to_bits`, 0 for resources (no entity has those bits)
    entity: u64,
    pub(crate) component: u32,
    pub(crate) this_run: u32,
    /// of the viewed field from the component
    offset: u32,
    /// the field names from the component to the viewed field, ids into the Lua `PATH_NAMES`
    path: u32,
}

/// Its address keys `argument` of view.lua in the registry, see [`view_reference_at`].
static ARGUMENT: u8 = 0;
/// The kinds of arguments `argument` of view.lua describes.
const ARGUMENT_VIEW: u32 = 1;
const ARGUMENT_VALUE: u32 = 2;
const ARGUMENT_MUTABLE: u32 = 3;

/// A mutable value (see view.lua) given to a call as a reference to a copy: `(address, size, copy)`.
type Copied = (usize, usize, ReflectReference);

thread_local! {
    /// The mutable values given to the running calls as copies, written back when their call ends.
    static COPIED: RefCell<Vec<Copied>> = const { RefCell::new(Vec::new()) };
    /// The number of running calls.
    static CALLS: Cell<usize> = const { Cell::new(0) };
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
                // Safety: the copy is a `Box` of the value's type (see `read_value`), `size` bytes, written to the mutable
                // value it was made from, alive on the call's stack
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

/// Registered functions replaced by Lua implementations on LuaJIT (made in Lua, so loops calling them compile): each
/// type, and its table in `lua_implementations` of view.lua. Seeded into the method caches of the type's references,
/// see [`push_lua_implementations`].
const LUA_IMPLEMENTATIONS: [(fn() -> TypeId, &std::ffi::CStr); 1] = [(
    TypeId::of::<bevy_mod_scripting_bindings::ScriptQueryBuilder>,
    c"ScriptQueryBuilder",
)];
/// Its address keys `lua_implementations` of view.lua in the registry.
static LUA_IMPLEMENTATIONS_KEY: u8 = 0;

/// Pushes the Lua implementations of registered functions of `type_id` (a table by function name), or nil.
/// `[-0, +1, m]`.
pub(crate) unsafe fn push_lua_implementations(l: *mut ffi::lua_State, type_id: TypeId) {
    unsafe {
        let Some((_, name)) = LUA_IMPLEMENTATIONS.iter().find(|(of, _)| of() == type_id) else {
            ffi::lua_pushnil(l);
            return;
        };
        // [.., implementations] -> [.., implementations, of the type] -> [.., of the type]
        if raw_get_p(l, ffi::LUA_REGISTRYINDEX, key(&LUA_IMPLEMENTATIONS_KEY)) != ffi::LUA_TTABLE {
            return;
        }
        ffi::lua_getfield(l, -1, name.as_ptr());
        ffi::lua_remove(l, -2);
    }
}

/// Its address keys `new_view` of view.lua in the registry, see [`push_view`].
static NEW_VIEW: u8 = 0;

/// Builds metatables for views and turns views back into references. Loaded once per state by [`install`].
const VIEWS: &str = include_str!("view.lua");

/// The view machinery of one Lua state, in its app data.
struct ViewRuntime {
    /// This state's epoch, read by Lua through its address: boxed so it never moves.
    context_epoch: Box<Cell<u64>>,
    /// `define(declarations, description)`, see `view.lua`
    define: Function,
    /// `c_function(slow, address, arguments, result)`, see `view.lua`
    c_function: Function,
    /// The C names of the overlays declared in this state
    declared: RefCell<HashSet<&'static str>>,
}

/// Loads the views of a new LuaJIT state, see [`crate::install`].
pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    // the FFI library, kept from scripts: `require "ffi"` gets an empty table, and nothing can open it again (opening
    // it twice resets the C types of every view)
    // Safety: protected mode, `luaopen_ffi` pushes the library
    let ffi_library: Table = unsafe {
        lua.exec_raw((), |l| {
            ffi::lua_pushcfunction(l, ffi::luaopen_ffi);
            ffi::lua_call(l, 0, 1);
        })
    }?;
    let package: Option<Table> = lua.globals().raw_get("package")?;
    if let Some(package) = package {
        let loaded: Option<Table> = package.raw_get("loaded")?;
        if let Some(loaded) = loaded {
            loaded.raw_set("ffi", lua.create_table()?)?;
        }
        let preload: Option<Table> = package.raw_get("preload")?;
        if let Some(preload) = preload {
            preload.raw_set("ffi", mlua::Value::Nil)?;
        }
    }

    let context_epoch = Box::new(Cell::new(fresh_epoch()));
    // Safety: the functions follow the Lua C API
    let view_to_reference = unsafe { lua.create_c_function(view_to_reference) }?;
    let exports: Table = lua.load(VIEWS).set_name("=bms_views").call((
        ffi_library,
        LightUserData(view_resolve as *mut c_void),
        LightUserData(structural_epoch().as_ptr() as *mut c_void),
        LightUserData(context_epoch.as_ptr() as *mut c_void),
        size_of::<ViewHeader>(),
        size_of::<ViewTarget>(),
        view_to_reference,
        cfg!(debug_assertions),
        // Safety: the functions follow the Lua C API
        unsafe { lua.create_c_function(value_reference) }?,
        value_description::<Entity>(lua)?,
        unsafe { lua.create_c_function(super::cursor::query_cursor) }?,
        unsafe { lua.create_c_function(super::cursor::cursor_reference) }?,
        unsafe { lua.create_c_function(super::cursor::free_cursor) }?,
        super::cursor::CURSOR_SIZES,
        unsafe { lua.create_c_function(overlay_function) }?,
        unsafe { lua.create_c_function(overlay_value_index) }?,
    ))?;
    // the exports Rust reaches through the Lua C API, by registry keys
    for (name, registry_key) in [
        ("lua_implementations", &LUA_IMPLEMENTATIONS_KEY),
        ("argument", &ARGUMENT),
        ("new_view", &NEW_VIEW),
    ] {
        let export: mlua::Value = exports.get(name)?;
        // Safety: protected mode, pops the value into the registry
        unsafe {
            lua.exec_raw::<()>(export, |l| {
                raw_set_p(l, ffi::LUA_REGISTRYINDEX, key(registry_key))
            })?;
        }
    }
    lua.set_app_data(ViewRuntime {
        context_epoch,
        define: exports.get("define")?,
        c_function: exports.get("c_function")?,
        declared: Default::default(),
    });
    Ok(())
}

/// Marks Rust entering this state's script code until the returned value is dropped: views made before are looked up
/// again while it runs, and views made while it runs once it returns. See [`crate::enter_script`].
pub(crate) fn enter(lua: &Lua) -> Option<impl Drop> {
    struct Restore(*const Cell<u64>, u64);
    impl Drop for Restore {
        fn drop(&mut self) {
            // Safety: the cell lives as long as the Lua state, which outlives the script code entered
            unsafe { (*self.0).set(self.1) }
        }
    }
    let runtime = lua.app_data_ref::<ViewRuntime>()?;
    let cell: *const Cell<u64> = &*runtime.context_epoch;
    let previous = runtime.context_epoch.replace(fresh_epoch());
    Some(Restore(cell, previous))
}

/// What a view of `reference` would point to, if it may be one: a component or resource root. Cheap, without the Lua
/// state or the world.
pub(crate) fn view_base(reference: &ReflectReference) -> Option<ViewBase> {
    if !reference.reflect_path.is_empty() {
        return None;
    }
    match reference.base.base_id() {
        ReflectBase::Component(entity, id) => Some(ViewBase::Component(*entity, *id)),
        ReflectBase::Resource(id) => Some(ViewBase::Resource(*id)),
        _ => None,
    }
}

/// A view, ready to be made by Lua: [`push_view`] (Lua C API) or [`try_view`] (mlua).
pub(crate) struct PreparedView {
    pub(crate) header: ViewHeader,
    pub(crate) c_name: &'static str,
}

/// The overlay of the type `type_id`, if it has one (its `ReflectFfiField` type data).
pub(crate) fn overlay_of(world: &WorldGuard, type_id: TypeId) -> Option<ReflectFfiField> {
    world
        .type_registry()
        .read()
        .get_type_data::<ReflectFfiField>(type_id)
        .copied()
}

/// What a view of a component or resource is made from: its type's overlay, or its schema (script components, see
/// [`bevy_mod_scripting_bindings::schema`]).
pub(crate) enum ViewSource {
    Overlay(ReflectFfiField),
    Schema(Arc<Schema>),
}

/// What a view of `reference`'s base would be made from, if it may be one.
pub(crate) fn view_source(world: &WorldGuard, reference: &ReflectReference) -> Option<ViewSource> {
    if reference.is_schema_reference() {
        let ReflectBase::Component(_, component_id) = reference.base.base_id() else {
            return None;
        };
        let registry = world.component_registry();
        let schema = registry.read().schema(*component_id).cloned();
        return schema.map(ViewSource::Schema);
    }
    overlay_of(world, reference.base.type_id()).map(ViewSource::Overlay)
}

/// The view of `reference` if it's a component or resource root with an overlay, see the [module docs](self). `None`
/// pushes it as a reference: other references, types without overlays, components which don't exist (the reference
/// gives the error when used). Doesn't run Lua, but the first time a state sees an overlay (to declare it).
pub(crate) fn prepare_view(
    lua: &Lua,
    reference: &ReflectReference,
) -> Result<Option<PreparedView>, InteropError> {
    let Some(base) = view_base(reference) else {
        return Ok(None);
    };
    let Ok(context) = ThreadWorldContainer::try_get_context() else {
        return Ok(None);
    };
    let world = context.world;
    let Some(source) = view_source(&world, reference) else {
        return Ok(None);
    };
    let (c_name, context_epoch) = {
        let Some(runtime) = lua.app_data_ref::<ViewRuntime>() else {
            return Ok(None);
        };
        (declare(lua, &runtime, source)?, runtime.context_epoch.get())
    };
    // Safety: the address goes to a view, used as `view_target` requires: epochs are checked on every access (and
    // `enter_script` renews this state's), writes go through the generated setters of the overlay's fields, which set
    // the changed tick, views of read-only targets write through references
    let target = match unsafe { world.view_target(base, true) } {
        Ok(Some(target)) => target,
        _ => return Ok(None),
    };
    let (entity, component) = match base {
        ViewBase::Component(entity, id) => (entity.to_bits(), id),
        ViewBase::Resource(id) => (0, id),
    };
    Ok(Some(PreparedView {
        header: ViewHeader {
            structural: structural_epoch().load(std::sync::atomic::Ordering::Relaxed),
            context: context_epoch,
            address: target.address as usize,
            changed_tick: target.changed_tick as usize,
            entity,
            component: component.index() as u32,
            this_run: target.this_run,
            offset: 0,
            path: 0,
        },
        c_name,
    }))
}

/// [`prepare_view`] made through mlua, for values pushed by mlua.
pub(crate) fn try_view(
    lua: &Lua,
    reference: &ReflectReference,
) -> Result<Option<mlua::Value>, InteropError> {
    let Some(view) = prepare_view(lua, reference)? else {
        return Ok(None);
    };
    // Safety: protected mode, `push_view` pushes the view
    unsafe { lua.exec_raw::<mlua::Value>((), |l| push_view(l, &view)) }
        .map(Some)
        .map_err(IntoInteropError::to_bms_error)
}

/// Makes and pushes a prepared view, `new_view` of view.lua called through the Lua C API. `[-0, +1, e]`: raises only
/// on memory errors (the view's type is declared), needs 3 free slots.
pub(crate) unsafe fn push_view(l: *mut ffi::lua_State, view: &PreparedView) {
    unsafe {
        // [.., new_view, c_name, header] -> [.., view]
        raw_get_p(l, ffi::LUA_REGISTRYINDEX, key(&NEW_VIEW));
        ffi::lua_pushlstring(l, view.c_name.as_ptr() as *const _, view.c_name.len());
        ffi::lua_pushlightuserdata(l, &view.header as *const ViewHeader as *mut c_void);
        ffi::lua_call(l, 2, 1);
    }
}

/// Declares an overlay or schema in this state the first time (see `define` in view.lua), returns its C name.
fn declare(
    lua: &Lua,
    runtime: &ViewRuntime,
    source: ViewSource,
) -> Result<&'static str, InteropError> {
    let c_name = match &source {
        ViewSource::Overlay(overlay) => (overlay.info)().c_decl.name,
        ViewSource::Schema(schema) => schema.c_name,
    };
    if !runtime.declared.borrow().contains(c_name) {
        // declared while the app data is borrowed: `define` only runs `ffi.cdef` and builds tables
        match source {
            ViewSource::Overlay(overlay) => define(lua, &runtime.define, (overlay.info)())?,
            ViewSource::Schema(schema) => define_schema(lua, &runtime.define, &schema)?,
        }
        runtime.declared.borrow_mut().insert(c_name);
    }
    Ok(c_name)
}

/// Declares a schema'd component's C structs and builds its views, see `define` in view.lua.
fn define_schema(lua: &Lua, define: &Function, schema: &Schema) -> Result<(), InteropError> {
    let mut overlays = Vec::new();
    let mut structs = Vec::new();
    let description = describe_schema(
        lua,
        &schema.component,
        schema.c_name,
        &mut overlays,
        &mut structs,
    )
    .map_err(IntoInteropError::to_bms_error)?;
    description
        .set("size", schema.component.layout().size())
        .map_err(IntoInteropError::to_bms_error)?;
    let mut decl_list = declarations(&overlays)
        .map_err(InteropError::external)?
        .iter()
        .map(|decl| [decl.name.to_owned(), decl.cdef.to_owned()])
        .collect::<Vec<_>>();
    decl_list.extend(structs);
    let decl_list = lua
        .create_sequence_from(decl_list)
        .map_err(IntoInteropError::to_bms_error)?;
    define
        .call::<()>((decl_list, description))
        .map_err(IntoInteropError::to_bms_error)
}

/// The description of the schema struct `ty` named `name` for `view.lua` (as [`describe`]'s), its C declaration pushed
/// to `structs` after those of its fields, the overlays its fields use to `overlays`.
fn describe_schema(
    lua: &Lua,
    ty: &SchemaType,
    name: &str,
    overlays: &mut Vec<CDecl>,
    structs: &mut Vec<[String; 2]>,
) -> mlua::Result<Table> {
    let SchemaType::Struct { fields, .. } = ty else {
        return Err(mlua::Error::external("only structs are described"));
    };
    let described = lua.create_table()?;
    let mut members = String::new();
    for field in fields {
        let (description, c_type) =
            describe_schema_field(lua, &field.ty, &field.name, name, overlays, structs)?;
        described.push(description)?;
        members.push_str(&format!("{c_type} {}; ", field.name));
    }
    structs.push([
        name.to_owned(),
        format!("typedef struct {{ {members}}} {name};"),
    ]);
    let description = lua.create_table()?;
    description.set("name", name)?;
    description.set("fields", described)?;
    Ok(description)
}

/// The description of a field of type `ty` named `field` of the schema struct `parent`, and its C type.
fn describe_schema_field(
    lua: &Lua,
    ty: &SchemaType,
    field: &str,
    parent: &str,
    overlays: &mut Vec<CDecl>,
    structs: &mut Vec<[String; 2]>,
) -> mlua::Result<(Table, String)> {
    let nested = format!("{parent}_{field}");
    Ok(match ty {
        SchemaType::Scalar(scalar) => {
            let description = lua.create_table()?;
            description.set("name", field)?;
            description.set("kind", "scalar")?;
            description.set("read_only", false)?;
            (description, scalar.c_name().to_owned())
        }
        SchemaType::Overlay { overlay, .. } => {
            let info = (overlay.info)();
            overlays.push(info.c_decl);
            (
                describe_field(lua, field, info, false)?,
                info.c_decl.name.to_owned(),
            )
        }
        SchemaType::Struct { .. } => {
            let description = lua.create_table()?;
            description.set("name", field)?;
            description.set("kind", "struct")?;
            description.set("read_only", false)?;
            description.set(
                "type",
                describe_schema(lua, ty, &nested, overlays, structs)?,
            )?;
            (description, nested)
        }
        SchemaType::Array { item, capacity, .. } => {
            let (item_description, item_c_type) =
                describe_schema_field(lua, item, "items", &nested, overlays, structs)?;
            structs.push([
                nested.clone(),
                format!(
                    "typedef struct {{ uint32_t len; {item_c_type} items[{capacity}]; }} {nested};"
                ),
            ]);
            let array = lua.create_table()?;
            array.set("name", nested.as_str())?;
            array.set("capacity", *capacity)?;
            array.set("item", item_description)?;
            let description = lua.create_table()?;
            description.set("name", field)?;
            description.set("kind", "array")?;
            description.set("read_only", false)?;
            description.set("type", array)?;
            (description, nested)
        }
    })
}

/// Declares an overlay in Lua and builds its views and mutable values, see `define` in `view.lua`.
fn define(lua: &Lua, define: &Function, info: OverlayInfo) -> Result<(), InteropError> {
    let decls = declarations(&[info.c_decl]).map_err(InteropError::external)?;
    let decl_list = lua
        .create_sequence_from(decls.iter().map(|decl| [decl.name, decl.cdef]))
        .map_err(IntoInteropError::to_bms_error)?;
    let description = describe(lua, info, false).map_err(IntoInteropError::to_bms_error)?;
    define
        .call::<()>((decl_list, description))
        .map_err(IntoInteropError::to_bms_error)
}

/// The registered type with the overlay named `name` in C, and its type data.
fn overlay_named(world: &WorldGuard, name: &str) -> Option<(TypeId, ReflectFfiField)> {
    world
        .type_registry()
        .read()
        .iter_with_data::<ReflectFfiField>()
        .find(|(_, overlay)| (overlay.info)().c_decl.name == name)
        .map(|(registration, overlay)| (registration.type_id(), *overlay))
}

/// The string at `idx`, if it is one.
unsafe fn string_at(l: *mut ffi::lua_State, idx: c_int) -> Option<String> {
    unsafe {
        let mut len = 0;
        let ptr = ffi::lua_tolstring(l, idx, &mut len) as *const u8;
        (!ptr.is_null())
            .then(|| String::from_utf8_lossy(std::slice::from_raw_parts(ptr, len)).into_owned())
    }
}

/// `overlay_value_index(name)` for view.lua: the value type index (see [`value_type_index`]) of the type with the
/// overlay `name`, or nothing.
unsafe extern "C-unwind" fn overlay_value_index(l: *mut ffi::lua_State) -> c_int {
    unsafe {
        run(l, || {
            let world = ThreadWorldContainer::try_get_context()?.world;
            Ok(
                match string_at(l, 1).and_then(|name| overlay_named(&world, &name)) {
                    Some((type_id, overlay)) => {
                        let index = value_type_index(type_id, overlay.read_value, overlay.size);
                        Ready::Integer(index as i64)
                    }
                    None => Ready::Nothing,
                },
            )
        })
    }
}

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

/// `function` as a Lua function calling its C thunk, see `c_function` in view.lua and [`CThunk`]. `None` if it has none,
/// or one of its types is neither a scalar nor has an overlay.
pub(crate) fn c_function(
    lua: &Lua,
    function: &DynamicScriptFunction,
    slow: &Function,
) -> Result<Option<Function>, InteropError> {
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
    let c_type = |type_id: TypeId| -> Result<Option<Table>, InteropError> {
        let (name, scalar) = match scalar_c_name(type_id) {
            Some(name) => (name, true),
            None => match overlay_of(&context.world, type_id) {
                Some(overlay) => (declare(lua, &runtime, ViewSource::Overlay(overlay))?, false),
                None => return Ok(None),
            },
        };
        let table = lua.create_table().map_err(IntoInteropError::to_bms_error)?;
        table
            .set("name", name)
            .map_err(IntoInteropError::to_bms_error)?;
        table
            .set("scalar", scalar)
            .map_err(IntoInteropError::to_bms_error)?;
        Ok(Some(table))
    };
    // `{ kind, type, other }`
    let describe = |c_type_of: CType| -> Result<Option<Table>, InteropError> {
        let (kind, first, second) = match c_type_of {
            CType::Of(type_id) => ("of", Some(type_id), None),
            CType::Mut(type_id) => ("mut", Some(type_id), None),
            CType::Either(left, right) => ("either", Some(left), Some(right)),
            CType::Optional(type_id) => ("optional", Some(type_id), None),
            CType::Nothing => ("nothing", None, None),
        };
        let table = lua.create_table().map_err(IntoInteropError::to_bms_error)?;
        table
            .set("kind", kind)
            .map_err(IntoInteropError::to_bms_error)?;
        for (key, type_id) in [("type", first), ("other", second)] {
            if let Some(type_id) = type_id {
                let Some(described) = c_type(type_id)? else {
                    return Ok(None);
                };
                table
                    .set(key, described)
                    .map_err(IntoInteropError::to_bms_error)?;
            }
        }
        Ok(Some(table))
    };
    let arguments = lua.create_table().map_err(IntoInteropError::to_bms_error)?;
    for argument in &thunk.arguments {
        let Some(described) = describe(*argument)? else {
            return Ok(None);
        };
        arguments
            .push(described)
            .map_err(IntoInteropError::to_bms_error)?;
    }
    let Some(result) = describe(thunk.result)? else {
        return Ok(None);
    };
    runtime
        .c_function
        .call((
            slow,
            LightUserData(thunk.call as *mut c_void),
            arguments,
            result,
        ))
        .map(Some)
        .map_err(IntoInteropError::to_bms_error)
}

/// `overlay_function(name, key)` for view.lua: the registered function `key` of the type with the overlay `name`, or
/// nothing.
unsafe extern "C-unwind" fn overlay_function(l: *mut ffi::lua_State) -> c_int {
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
            with_raw(l, |lua, _| super::native::native_function(lua, function))
                .map(|function| Ready::Value(mlua::Value::Function(function)))
                .map_err(IntoInteropError::to_bms_error)
        })
    }
}

/// A struct overlay for `view.lua`: `{ name, fields = { { name, kind, read_only, type, none_tag } } }`, `kind`
/// one of `scalar`, `struct`, `option` (`None` or `Some(_0)` with a tag up to 8 bytes; its payload kind and `type` in
/// `payload`), or `slow` (through a reference: enums, opaque fields, 16-byte tags).
fn describe(lua: &Lua, info: OverlayInfo, read_only: bool) -> mlua::Result<Table> {
    let read_only = read_only || info.c_read_only;
    let fields = lua.create_table()?;
    for field in info.fields {
        fields.push(describe_field(lua, field.name, (field.info)(), read_only)?)?;
    }
    let description = lua.create_table()?;
    description.set("name", info.c_decl.name)?;
    description.set("fields", fields)?;
    Ok(description)
}

fn describe_field(
    lua: &Lua,
    name: &str,
    info: OverlayInfo,
    read_only: bool,
) -> mlua::Result<Table> {
    let field = lua.create_table()?;
    field.set("name", name)?;
    let read_only = read_only || info.c_read_only;
    field.set("read_only", read_only)?;
    if info.is_scalar() {
        field.set("kind", "scalar")?;
    } else if info.is_enum() {
        match option_shape(&info) {
            Some((none_tag, payload)) => {
                field.set("kind", "option")?;
                field.set("none_tag", none_tag)?;
                field.set("payload", describe_field(lua, "_0", payload, read_only)?)?;
            }
            None => field.set("kind", "slow")?,
        }
    } else if info.fields.is_empty() {
        field.set("kind", "slow")?;
    } else {
        field.set("kind", "struct")?;
        field.set("type", describe(lua, info, read_only)?)?;
    }
    Ok(field)
}

/// The `None` tag and `Some` payload of an `Option` overlay whose tag fits a Lua number compare: references read
/// options as nil or their payload (`into_script_erased`), views the same.
fn option_shape(info: &OverlayInfo) -> Option<(u64, OverlayInfo)> {
    if !(info.type_name)().starts_with("core::option::Option<") {
        return None;
    }
    let [first, second] = info.variants else {
        return None;
    };
    let (none, some) = match (first.name, second.name) {
        ("None", "Some") => (first, second),
        ("Some", "None") => (second, first),
        _ => return None,
    };
    let [payload] = some.fields else {
        return None;
    };
    if !none.fields.is_empty() || none.tag.is_empty() || none.tag.len() > 8 || payload.name != "_0"
    {
        return None;
    }
    let mut bytes = [0u8; 8];
    let len = none.tag.len();
    // the tag is a C integer of its width: its value is its bytes in native order
    if cfg!(target_endian = "little") {
        bytes[..len].copy_from_slice(none.tag);
        Some((u64::from_le_bytes(bytes), (payload.info)()))
    } else {
        bytes[8 - len..].copy_from_slice(none.tag);
        Some((u64::from_be_bytes(bytes), (payload.info)()))
    }
}

/// What Rust takes for the view or value at `idx`: the reference it stands for, made from its description by `argument`
/// of view.lua (no userdata for it). `None` for other values. `[-0, +0, -]`: Lua runs in protected mode.
pub(crate) unsafe fn view_reference_at(l: *mut ffi::lua_State, idx: c_int) -> Option<ScriptValue> {
    unsafe {
        if ffi::lua_type(l, idx) != ffi::LUA_TCDATA || ffi::lua_checkstack(l, 3) == 0 {
            return None;
        }
        let idx = ffi::lua_absindex(l, idx);
        let top = ffi::lua_gettop(l);
        // [.., argument, v] -> pcall -> [.., kind, ..description] (or an error)
        if raw_get_p(l, ffi::LUA_REGISTRYINDEX, key(&ARGUMENT)) != ffi::LUA_TFUNCTION {
            ffi::lua_settop(l, top);
            return None;
        }
        ffi::lua_pushvalue(l, idx);
        let described = ffi::lua_pcall(l, 1, ffi::LUA_MULTRET, 0) == 0;
        let (first, last) = (top + 1, ffi::lua_gettop(l));
        let value = match (described && last >= first).then(|| ffi::lua_tonumber(l, first) as u32) {
            Some(ARGUMENT_VIEW) => view_reference_from(l, first + 1, last).ok(),
            // Safety: `argument` described the value at `idx`, alive while it's on the stack
            Some(ARGUMENT_VALUE) => allocated_value(
                ffi::lua_tonumber(l, first + 1) as usize,
                ffi::lua_tonumber(l, first + 2) as usize,
            )
            .ok()
            .map(|(reference, _)| reference),
            // Safety: as above
            Some(ARGUMENT_MUTABLE) => {
                let address = ffi::lua_tonumber(l, first + 2) as usize;
                allocated_value(ffi::lua_tonumber(l, first + 1) as usize, address)
                    .ok()
                    .map(|(reference, size)| {
                        if CALLS.get() > 0 {
                            COPIED.with_borrow_mut(|copied| {
                                copied.push((address, size, reference.clone()))
                            });
                        }
                        reference
                    })
            }
            _ => None,
        };
        ffi::lua_settop(l, top);
        value.map(ScriptValue::Reference)
    }
}

// ---------------------------------------------------------------- FFI functions, called by view.lua

// ---------------------------------------------------------------- values

/// Reads a value of an overlay type from its bytes.
type ReadValue = unsafe fn(*const u8) -> Box<dyn Reflect>;

/// The types of values (immutable copies of overlay types, see view.lua) Lua made so far, by index.
static VALUE_TYPES: Mutex<Vec<(TypeId, ReadValue, usize)>> = Mutex::new(Vec::new());

/// # Safety
/// `bytes` are the bytes of a `T`.
unsafe fn read_value<T: Reflect + Copy>(bytes: *const u8) -> Box<dyn Reflect> {
    // Safety: promised by the caller, `T: Copy` so the copy owns nothing the original owns too
    Box::new(unsafe { bytes.cast::<T>().read_unaligned() })
}

fn value_type_index(type_id: TypeId, read: ReadValue, size: usize) -> usize {
    let mut types = VALUE_TYPES.lock().unwrap_or_else(PoisonError::into_inner);
    match types.iter().position(|(of, _, _)| *of == type_id) {
        Some(index) => index,
        None => {
            types.push((type_id, read, size));
            types.len() - 1
        }
    }
}

/// The value type of `T` for view.lua: `{ declarations, name, index }`.
fn value_description<T: Reflect + Copy + bevy_mod_scripting_ffi::FfiField>(
    lua: &Lua,
) -> mlua::Result<Table> {
    let decls = declarations(&[T::C_DECL]).map_err(mlua::Error::external)?;
    let description = lua.create_table()?;
    description.set(
        "declarations",
        lua.create_sequence_from(decls.iter().map(|decl| [decl.name, decl.cdef]))?,
    )?;
    description.set("name", T::C_DECL.name)?;
    description.set(
        "index",
        value_type_index(TypeId::of::<T>(), read_value::<T>, size_of::<T>()),
    )?;
    Ok(description)
}

/// `value_reference(index, address)` for view.lua: a reference to an allocated copy of the value at `address`, of the
/// value type at `index`. Only called by view.lua, with a live value of that type.
unsafe extern "C-unwind" fn value_reference(l: *mut ffi::lua_State) -> c_int {
    unsafe {
        run(l, || {
            let (reference, _) = allocated_value(
                ffi::lua_tonumber(l, 1) as usize,
                ffi::lua_tonumber(l, 2) as usize,
            )?;
            let mut ret = super::native::LuaReturn::new();
            bevy_mod_scripting_bindings::native::ReturnSink::script_value(
                &mut ret,
                ScriptValue::Reference(reference),
            )?;
            ret.prepare(l)
        })
    }
}

/// A reference to an allocated copy of the value at `address`, of the value type at `index`, and the value's size.
///
/// # Safety
/// `address` holds a value of that type, alive during the call (view.lua passes the values it made).
unsafe fn allocated_value(
    index: usize,
    address: usize,
) -> Result<(ReflectReference, usize), InteropError> {
    let (read, size) = VALUE_TYPES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(index)
        .map(|(_, read, size)| (*read, *size))
        .ok_or_else(|| InteropError::str("not a value type"))?;
    // Safety: promised by the caller
    let copy = ReflectReference::new_allocated_boxed(unsafe { read(address as *const u8) });
    Ok((copy, size))
}

/// Looks up a view's component again: 0 found (written to `out`), 1 no longer exists, 2 not accessible here or no
/// world, 3 panicked. Called through FFI: never touches a Lua state.
unsafe extern "C" fn view_resolve(
    entity: u64,
    component: u32,
    write: bool,
    out: *mut ViewTarget,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Ok(context) = ThreadWorldContainer::try_get_context() else {
            return 2;
        };
        let component = ComponentId::new(component as usize);
        let base = if entity == 0 {
            ViewBase::Resource(component)
        } else {
            match Entity::try_from_bits(entity) {
                Some(entity) => ViewBase::Component(entity, component),
                None => return 1,
            }
        };
        // Safety: as in `try_view`, the target goes to the view which asked for it
        match unsafe { context.world.view_target(base, write) } {
            Ok(Some(target)) => {
                // Safety: `out` is a `bms_view_target` of view.lua
                unsafe { out.write(target) };
                0
            }
            Ok(None) => 1,
            Err(_) => 2,
        }
    }))
    .unwrap_or(3)
}

/// The reference a view stands for: `[entity low bits, entity high bits, component, path names..]`, only called by
/// view.lua with a view's header.
unsafe extern "C-unwind" fn view_to_reference(l: *mut ffi::lua_State) -> c_int {
    unsafe {
        run(l, || {
            let reference = view_reference_from(l, 1, ffi::lua_gettop(l))?;
            super::reference::prepare_reference(l, reference)
        })
    }
}

/// The reference of a view described by the stack values `first..=last`: its entity's low and high bits, its component
/// and its field path names (see view.lua).
unsafe fn view_reference_from(
    l: *mut ffi::lua_State,
    first: c_int,
    last: c_int,
) -> Result<ReflectReference, InteropError> {
    unsafe {
        let number = |idx| ffi::lua_tonumber(l, idx);
        let bits = number(first) as u64 | ((number(first + 1) as u64) << 32);
        let component = ComponentId::new(number(first + 2) as usize);
        let world = ThreadWorldContainer::try_get_context()?.world;
        let type_id = world
            .as_unsafe_world_cell()?
            .components()
            .get_info(component)
            .and_then(|info| info.type_id())
            // schema'd script components have none, see `bevy_mod_scripting_bindings::schema`
            .or_else(|| {
                let registry = world.component_registry();
                let schema = registry.read().schema(component).is_some();
                schema.then(TypeId::of::<ScriptStruct>)
            })
            .ok_or_else(|| InteropError::str("the component of this view has no Rust type"))?;
        // Safety: `type_id` is the type of the component with id `component`
        let mut reference = if bits == 0 {
            ReflectReference::new_resource_ref_by_id(component, type_id)
        } else {
            let entity = Entity::try_from_bits(bits)
                .ok_or_else(|| InteropError::str("a view holds an invalid entity"))?;
            ReflectReference::new_component_ref_by_id(entity, component, type_id)
        };
        for idx in first + 3..=last {
            let mut len = 0;
            let ptr = ffi::lua_tolstring(l, idx, &mut len) as *const u8;
            let name = String::from_utf8_lossy(std::slice::from_raw_parts(ptr, len));
            reference.push_path(field_part(name));
        }
        Ok(reference)
    }
}

/// The path part of an overlay field: `_N` is tuple field `N`.
fn field_part(name: Cow<'_, str>) -> ReferencePart {
    match name.strip_prefix('_').and_then(|index| index.parse().ok()) {
        Some(index) => ReferencePart::IntegerAccess(index),
        None => ReferencePart::StringAccess(Cow::Owned(name.into_owned())),
    }
}
