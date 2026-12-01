//! LuaJIT views: components and resources with an overlay (see [`bevy_mod_scripting_ffi`]) are cdata holding their
//! address in storage, whose fields generated Lua reads and writes in place, so loops over them compile.
//!
//! ```text
//! world.get_component(e, Transform)      a component root reference is pushed as a view (`try_view`)
//! t.translation.x = 1                    Lua: epochs hold? -> store at address + offset, then mark the row changed (FFI)
//!                                        epochs changed?   -> look the component up again (FFI), then the same
//! t:rotate_y(0.1), tostring(t), t + v    anything else: the view as a reference (C), today's path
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
};

use bevy_ecs::{component::ComponentId, entity::Entity};
use bevy_mod_scripting_bindings::{
    ReflectBase, ReflectReference, ScriptValue, error::InteropError, path::ReferencePart,
};
use bevy_mod_scripting_ffi::{OverlayInfo, ReflectFfiField, declarations};
use bevy_mod_scripting_world::{
    ThreadWorldContainer,
    view::{TICK_IS_U32, ViewBase, ViewTarget, fresh_epoch, structural_epoch},
};
use bevy_platform::collections::HashMap;
use mlua::{Function, LightUserData, Lua, Table, ffi};

use super::native::{key, raw_get_p, raw_set_p, run};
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

/// Its address keys the Lua function turning a view into a reference in the registry, see [`view_reference_at`].
static VIEW_REFERENCE: u8 = 0;

/// The registry name of the functions of `ScriptQueryBuilder` made in Lua, see `push_metatable` in reference.rs.
pub(crate) const QUERY_OVERRIDES: &str = "bms_query_overrides";
pub(crate) const QUERY_OVERRIDES_C: &std::ffi::CStr = c"bms_query_overrides";

/// The registry name of `new_view` of view.lua, see [`push_view`].
const NEW_VIEW: &str = "bms_new_view";
const NEW_VIEW_C: &std::ffi::CStr = c"bms_new_view";

thread_local! {
    /// Types found to have no overlay, so most references skip the Lua state and the world. Overlays belong to Rust
    /// types (not to an app), so a type registered with `ReflectFfiField` after a script ran only misses its views.
    static NO_OVERLAY: RefCell<bevy_platform::collections::HashSet<TypeId>> = RefCell::default();
}

/// Builds metatables for views and turns views back into references. Loaded once per state by [`install`].
const VIEWS: &str = include_str!("view.lua");

/// The view machinery of one Lua state, in its app data.
struct ViewRuntime {
    /// This state's epoch, read by Lua through its address: boxed so it never moves.
    context_epoch: Box<Cell<u64>>,
    /// `define(declarations, description)`, see `view.lua`
    define: Function,
    /// The C name of each type looked up so far, `None` without an overlay
    c_names: RefCell<HashMap<TypeId, Option<&'static str>>>,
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
        unsafe { lua.create_c_function(super::cursor::entity_reference) }?,
        unsafe { lua.create_c_function(super::cursor::query_cursor) }?,
        unsafe { lua.create_c_function(super::cursor::cursor_reference) }?,
        unsafe { lua.create_c_function(super::cursor::free_cursor) }?,
        super::cursor::CURSOR_SIZES,
    ))?;
    // `ScriptQueryBuilder.iter` made in Lua, seeded into the method caches of query references, see `push_metatable`
    lua.set_named_registry_value(QUERY_OVERRIDES, exports.get::<Table>("query_overrides")?)?;
    let view_reference: Function = exports.get("view_reference")?;
    // Safety: protected mode, pops the function into the registry
    unsafe {
        lua.exec_raw::<()>(view_reference, |l| {
            raw_set_p(l, ffi::LUA_REGISTRYINDEX, key(&VIEW_REFERENCE))
        })?;
    }
    // `new_view(c_name, header)` is also called through the Lua C API, see `push_view`
    lua.set_named_registry_value(NEW_VIEW, exports.get::<Function>("new_view")?)?;
    lua.set_app_data(ViewRuntime {
        context_epoch,
        define: exports.get("define")?,
        c_names: Default::default(),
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

/// What a view of `reference` would point to, if it may be one: a component or resource root of a type not known to
/// have no overlay. Cheap, without the Lua state or the world.
pub(crate) fn view_base(reference: &ReflectReference) -> Option<ViewBase> {
    if !reference.reflect_path.is_empty() {
        return None;
    }
    let base = match reference.base.base_id() {
        ReflectBase::Component(entity, id) => ViewBase::Component(*entity, *id),
        ReflectBase::Resource(id) => ViewBase::Resource(*id),
        _ => return None,
    };
    let type_id = reference.base.type_id();
    (!NO_OVERLAY.with_borrow(|types| types.contains(&type_id))).then_some(base)
}

/// A view, ready to be made by Lua: [`push_view`] (Lua C API) or [`try_view`] (mlua).
pub(crate) struct PreparedView {
    pub(crate) header: ViewHeader,
    pub(crate) c_name: &'static str,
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
    let type_id = reference.base.type_id();
    let (c_name, context_epoch, world) = {
        let Some(runtime) = lua.app_data_ref::<ViewRuntime>() else {
            return Ok(None);
        };
        let cached = runtime.c_names.borrow().get(&type_id).copied();
        // most types have no overlay: known without the world
        if cached == Some(None) {
            return Ok(None);
        }
        let Ok(context) = ThreadWorldContainer::try_get_context() else {
            return Ok(None);
        };
        let world = context.world;
        let c_name = match cached {
            Some(c_name) => c_name,
            None => {
                let info = world
                    .type_registry()
                    .read()
                    .get_type_data::<ReflectFfiField>(type_id)
                    .map(|data| (data.info)());
                let c_name = match info {
                    Some(info) => {
                        // declared while the app data is borrowed: `define` only runs `ffi.cdef` and builds tables
                        define(lua, &runtime.define, info)?;
                        Some(info.c_decl.name)
                    }
                    None => {
                        NO_OVERLAY.with_borrow_mut(|types| types.insert(type_id));
                        None
                    }
                };
                runtime.c_names.borrow_mut().insert(type_id, c_name);
                c_name
            }
        };
        let Some(c_name) = c_name else {
            return Ok(None);
        };
        (c_name, runtime.context_epoch.get(), world)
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
    let new_view: Function = lua
        .named_registry_value(NEW_VIEW)
        .map_err(IntoInteropError::to_bms_error)?;
    new_view
        .call::<mlua::Value>((
            view.c_name,
            LightUserData(&view.header as *const ViewHeader as *mut c_void),
        ))
        .map(Some)
        .map_err(IntoInteropError::to_bms_error)
}

/// Makes and pushes a prepared view, `new_view` of view.lua called through the Lua C API. `[-0, +1, e]`: raises only
/// on memory errors (the view's type is declared), needs 3 free slots.
pub(crate) unsafe fn push_view(l: *mut ffi::lua_State, view: &PreparedView) {
    unsafe {
        // [.., new_view, c_name, header] -> [.., view]
        ffi::lua_getfield(l, ffi::LUA_REGISTRYINDEX, NEW_VIEW_C.as_ptr());
        ffi::lua_pushlstring(l, view.c_name.as_ptr() as *const _, view.c_name.len());
        ffi::lua_pushlightuserdata(l, &view.header as *const ViewHeader as *mut c_void);
        ffi::lua_call(l, 2, 1);
    }
}

/// Declares an overlay in Lua and builds its views, see `define` in `view.lua`.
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

/// C integers LuaJIT reads as 64-bit cdata, made numbers like the values of references.
const WIDE: [&str; 4] = ["uint64_t", "int64_t", "uintptr_t", "intptr_t"];

/// A struct overlay for `view.lua`: `{ name, fields = { { name, kind, wide, read_only, type, none_tag } } }`, `kind`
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
        field.set("wide", WIDE.contains(&info.c_decl.name))?;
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

/// The reference a view at `idx` stands for, if it's a view. `[-0, +0, -]`: the conversion runs in protected mode.
pub(crate) unsafe fn view_reference_at(l: *mut ffi::lua_State, idx: c_int) -> Option<ScriptValue> {
    unsafe {
        if ffi::lua_type(l, idx) != ffi::LUA_TCDATA || ffi::lua_checkstack(l, 3) == 0 {
            return None;
        }
        let idx = ffi::lua_absindex(l, idx);
        // [.., view_reference, v] -> pcall -> [.., reference | nil | error]
        if raw_get_p(l, ffi::LUA_REGISTRYINDEX, key(&VIEW_REFERENCE)) != ffi::LUA_TFUNCTION {
            ffi::lua_pop(l, 1);
            return None;
        }
        ffi::lua_pushvalue(l, idx);
        if ffi::lua_pcall(l, 1, 1, 0) != 0 {
            ffi::lua_pop(l, 1);
            return None;
        }
        let value = super::reference::userdata_at(l, -1);
        ffi::lua_pop(l, 1);
        value
    }
}

// ---------------------------------------------------------------- FFI functions, called by view.lua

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
            let number = |idx| ffi::lua_tonumber(l, idx);
            let bits = number(1) as u64 | ((number(2) as u64) << 32);
            let component = ComponentId::new(number(3) as usize);
            let world = ThreadWorldContainer::try_get_context()?.world;
            let type_id = world
                .as_unsafe_world_cell()?
                .components()
                .get_info(component)
                .and_then(|info| info.type_id())
                .ok_or_else(|| InteropError::str("the component of this view has no Rust type"))?;
            // Safety: `type_id` is the type of the component with id `component`
            let mut reference = if bits == 0 {
                ReflectReference::new_resource_ref_by_id(component, type_id)
            } else {
                let entity = Entity::try_from_bits(bits)
                    .ok_or_else(|| InteropError::str("a view holds an invalid entity"))?;
                ReflectReference::new_component_ref_by_id(entity, component, type_id)
            };
            for idx in 4..=ffi::lua_gettop(l) {
                let mut len = 0;
                let ptr = ffi::lua_tolstring(l, idx, &mut len) as *const u8;
                let name = String::from_utf8_lossy(std::slice::from_raw_parts(ptr, len));
                reference.push_path(field_part(name));
            }
            super::reference::prepare_reference(l, reference)
        })
    }
}

/// The path part of an overlay field: `_N` is tuple field `N`.
fn field_part(name: Cow<'_, str>) -> ReferencePart {
    match name.strip_prefix('_').and_then(|index| index.parse().ok()) {
        Some(index) => ReferencePart::IntegerAccess(index),
        None => ReferencePart::StringAccess(Cow::Owned(name.into_owned())),
    }
}
