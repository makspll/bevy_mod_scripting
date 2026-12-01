//! References to reflected values ([`ScriptValue::Reference`]) and types ([`ScriptValue::Type`]) in Lua: raw userdata with
//! one metatable per [`CacheKey`], whose `__index` caches functions in a Lua table the first time they're looked up.
//!
//! ```text
//! v:length()   1st: __index (Lua) -> cache["length"] is nil -> reference_index (C) -> dispatch -> (f, true)
//!                   -> __index (Lua) sets cache["length"] = f
//!              then: __index (Lua) -> cache["length"], no C call
//! v.x          fields aren't cached: reference_index returns (x, false) every time
//! Vec3.new     the same through type_index, cached per type
//! ```
//!
//! What a member is depends on the value's type, the key: a reference's tail type, plus the type it stands for if it's a
//! type registration (`Vec3.new` on the `Vec3` of `import_namespace`) or an enum variant (`KeyCode.KeyA`), see
//! [`represented_type_id`]; a type itself for [`ScriptValue::Type`]. Only functions found by that type are cached
//! ([`dispatch::Member::Method`], [`dispatch::Member::Function`]): functions registered, replaced or removed after a state
//! cached one aren't seen by it. References whose type can't be read get a metatable without a cache.
//!
//! Metatables are built in Lua (`METATABLE_BUILDER`) around the C functions which touch Rust values. Userdata are told
//! apart by a marker in their metatable, which scripts can't reach (`__metatable` is `false`). The stack notation is the
//! one of [`super::native`].
#![allow(unsafe_code)]

use std::{
    any::TypeId,
    borrow::Cow,
    ffi::c_void,
    os::raw::c_int,
    sync::{Mutex, PoisonError},
};

use bevy_mod_scripting_bindings::{
    ReflectReference, ScriptValue, dispatch, error::InteropError, native::ReturnSink,
    world_extensions::represented_type_id,
};
use bevy_mod_scripting_bindings_domain::ScriptOperatorNames;
use bevy_mod_scripting_world::ThreadWorldContainer;
use bevy_platform::collections::HashMap;
use mlua::{FromLua, IntoLua, Lua, ffi};

use super::native::{
    EQ, LE, LT, LuaReturn, Ready, key, native_function, push_comparison, raise_str, raw_get_p,
    raw_set_p, reference_operator_function, run, script_value_at, with_raw,
};
use super::script_value::LUA_CALLER_CONTEXT;
use crate::IntoInteropError;

/// Lua wrapper for [`ReflectReference`], converting to and from the userdata scripts hold.
#[derive(Debug, Clone, PartialEq)]
pub struct LuaReflectReference(pub ReflectReference);

impl AsRef<ReflectReference> for LuaReflectReference {
    fn as_ref(&self) -> &ReflectReference {
        &self.0
    }
}

impl From<LuaReflectReference> for ReflectReference {
    fn from(value: LuaReflectReference) -> Self {
        value.0
    }
}

impl From<ReflectReference> for LuaReflectReference {
    fn from(value: ReflectReference) -> Self {
        Self(value)
    }
}

impl IntoLua for LuaReflectReference {
    fn into_lua(self, lua: &Lua) -> mlua::Result<mlua::Value> {
        push_value(lua, Userdata::Reference(self.0))
    }
}

impl FromLua for LuaReflectReference {
    fn from_lua(value: mlua::Value, lua: &Lua) -> mlua::Result<Self> {
        match userdata_value(lua, &value) {
            Some(ScriptValue::Reference(reference)) => Ok(Self(reference)),
            _ => Err(not_a("LuaReflectReference", &value)),
        }
    }
}

/// A type itself, i.e. what [`ScriptValue::Type`] is in Lua. Indexing it reaches the type's static members, i.e.
/// `Entity.from_raw(..)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LuaTypeRef(pub TypeId);

impl IntoLua for LuaTypeRef {
    fn into_lua(self, lua: &Lua) -> mlua::Result<mlua::Value> {
        push_value(lua, Userdata::Type(self.0))
    }
}

impl FromLua for LuaTypeRef {
    fn from_lua(value: mlua::Value, lua: &Lua) -> mlua::Result<Self> {
        match userdata_value(lua, &value) {
            Some(ScriptValue::Type(type_id)) => Ok(Self(type_id)),
            _ => Err(not_a("LuaTypeRef", &value)),
        }
    }
}

fn not_a(to: &str, value: &mlua::Value) -> mlua::Error {
    mlua::Error::FromLuaConversionError {
        from: value.type_name(),
        to: to.to_owned(),
        message: None,
    }
}

// ---------------------------------------------------------------- userdata

/// Their addresses mark the metatables of references (0) and types (1), and key the function building metatables in the
/// registry (2), see [`install`]
static KEYS: [u8; 3] = [0; 3];
const REFERENCE_MARKER: usize = 0;
const TYPE_MARKER: usize = 1;
const METATABLE_BUILDER_KEY: usize = 2;

/// The alignment of userdata values: Lua only guarantees its own maximum alignment, blocks have room to round up to it.
const ALIGN: usize = if align_of::<ReflectReference>() > align_of::<TypeId>() {
    align_of::<ReflectReference>()
} else {
    align_of::<TypeId>()
};

fn align_up(block: *mut u8) -> *mut u8 {
    let padding = (ALIGN - (block as usize & (ALIGN - 1))) & (ALIGN - 1);
    block.wrapping_add(padding)
}

/// A value kept in a userdata.
pub(crate) enum Userdata {
    Reference(ReflectReference),
    Type(TypeId),
}

/// The aligned value of the userdata at `idx` if its metatable has `marker`. `[-0, +0, -]`, needs 2 free slots.
///
/// ```text
/// [.., v, ..] -> getmetatable -> [.., v, .., mt] -> rawget marker -> [.., v, .., mt, mt[marker]] -> pop 2 -> [.., v, ..]
/// ```
unsafe fn marked(l: *mut ffi::lua_State, idx: c_int, marker: usize) -> Option<*mut u8> {
    unsafe {
        if ffi::lua_type(l, idx) != ffi::LUA_TUSERDATA {
            return None;
        }
        let block = ffi::lua_touserdata(l, idx) as *mut u8;
        // nothing is pushed without a metatable
        if block.is_null() || ffi::lua_getmetatable(l, idx) == 0 {
            return None;
        }
        let is_marked = raw_get_p(l, -1, key(&KEYS[marker])) != ffi::LUA_TNIL;
        ffi::lua_pop(l, 2);
        is_marked.then(|| align_up(block))
    }
}

/// The reference at `idx` if it is one, borrowed from its userdata (alive while that's on the stack). `[-0, +0, -]`,
/// needs 2 free slots.
pub(crate) unsafe fn reference_at<'a>(
    l: *mut ffi::lua_State,
    idx: c_int,
) -> Option<&'a ReflectReference> {
    // Safety: userdata with a reference metatable hold a reference until they're collected, which takes the metatable
    unsafe { marked(l, idx, REFERENCE_MARKER).map(|value| &*(value as *const ReflectReference)) }
}

/// The type at `idx` if it is one. `[-0, +0, -]`, needs 2 free slots.
pub(crate) unsafe fn type_at(l: *mut ffi::lua_State, idx: c_int) -> Option<TypeId> {
    // Safety: userdata with a type metatable hold a type id
    unsafe { marked(l, idx, TYPE_MARKER).map(|value| *(value as *const TypeId)) }
}

/// The reference or type at `idx` if it is one. `[-0, +0, -]`, needs 2 free slots.
pub(crate) unsafe fn userdata_at(l: *mut ffi::lua_State, idx: c_int) -> Option<ScriptValue> {
    unsafe {
        if let Some(reference) = reference_at(l, idx) {
            return Some(ScriptValue::Reference(reference.clone()));
        }
        type_at(l, idx).map(ScriptValue::Type)
    }
}

/// The reference or type held by mlua as `value`, if it is one.
pub(crate) fn userdata_value(lua: &Lua, value: &mlua::Value) -> Option<ScriptValue> {
    let mlua::Value::UserData(userdata) = value else {
        return None;
    };
    let mut found = None;
    // Safety: `exec_raw` pushes the userdata and balances the stack, the lookup only reads
    let _ = unsafe {
        lua.exec_raw::<()>(userdata, |l| {
            if ffi::lua_checkstack(l, 2) != 0 {
                found = userdata_at(l, -1);
            }
        })
    };
    found
}

// ---------------------------------------------------------------- metatables

/// What the members of a userdata are found by: one metatable, and cache, each.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum CacheKey {
    /// A reference.
    Reference {
        /// The type of the value it points to.
        tail_type_id: TypeId,
        /// The type it stands for, if it's a type registration or an enum variant, see [`represented_type_id`].
        represented_type_id: Option<TypeId>,
    },
    /// A reference whose type can't be read: nothing cached.
    Uncached,
    /// A type.
    Type {
        /// The type itself.
        type_id: TypeId,
    },
}

/// The registry key of the metatable of `cache_key`, the same in every Lua state: a small id as a light userdata, which
/// is never dereferenced (real addresses, like the ones of `KEYS` or mlua's keys, are far above the ids).
pub(crate) fn registry_key(cache_key: CacheKey) -> *mut c_void {
    static IDS: Mutex<Option<HashMap<CacheKey, usize>>> = Mutex::new(None);
    let mut ids = IDS.lock().unwrap_or_else(PoisonError::into_inner);
    let ids = ids.get_or_insert_with(HashMap::default);
    // ids start at 1, null is no key
    let next_id = ids.len() + 1;
    let id = *ids.entry(cache_key).or_insert(next_id);
    std::ptr::without_provenance_mut(id)
}

/// The key of a reference, read through the world of the running script (its tail type may need the value's path).
pub(crate) fn reference_key(reference: &ReflectReference) -> CacheKey {
    let Ok(context) = ThreadWorldContainer::try_get_context() else {
        return CacheKey::Uncached;
    };
    let world = context.world;
    match reference.tail_type_id(world.clone()) {
        Ok(Some(tail_type_id)) => CacheKey::Reference {
            tail_type_id,
            represented_type_id: represented_type_id(&world, reference, tail_type_id),
        },
        _ => CacheKey::Uncached,
    }
}

fn userdata_key(value: &Userdata) -> CacheKey {
    match value {
        Userdata::Reference(reference) => reference_key(reference),
        Userdata::Type(type_id) => CacheKey::Type { type_id: *type_id },
    }
}

/// Lua making the function which builds metatables, run once per state by [`install`]. It gets the markers, the C
/// functions of references and types, and the other metamethods of references (shared by all of their metatables, so
/// comparisons work across types on every Lua version), and returns `build(is_type, cached)`.
///
/// With `cached`, `__index` keeps the functions the C function returns as cacheable (`member, true`) in a table of the
/// metatable, a plain table: hits never leave Lua.
const METATABLE_BUILDER: &str = r#"
local rawset, next = rawset, next
return function(reference_marker, type_marker, reference_index, type_index, reference_metamethods)
    -- `seed`: members the cache starts with, functions made in Lua replacing registered ones
    local function cached_index(index, seed)
        local cache = {}
        if seed then
            for key, member in next, seed do
                cache[key] = member
            end
        end
        return function(self, key)
            local member = cache[key]
            if member ~= nil then
                return member
            end
            local value, cacheable = index(self, key)
            if cacheable then
                rawset(cache, key, value)
            end
            return value
        end
    end
    return function(is_type, cached, seed)
        local metatable = { __metatable = false }
        local index
        if is_type then
            metatable[type_marker] = true
            metatable.__name = "BMS type"
            index = type_index
        else
            metatable[reference_marker] = true
            metatable.__name = "BMS reference"
            for name, metamethod in next, reference_metamethods do
                metatable[name] = metamethod
            end
            index = reference_index
        end
        metatable.__index = cached and cached_index(index, seed) or index
        return metatable
    end
end
"#;

/// Makes the function building metatables in a new state, see [`crate::install`]. Pushing a reference or type into a state
/// without it is an error.
pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let make_builder: mlua::Function = lua
        .load(METATABLE_BUILDER)
        .set_name("=bms_metatables")
        .eval()?;
    let c_function = |function: ffi::lua_CFunction| {
        // Safety: the functions follow the Lua C API, see each
        unsafe { lua.create_c_function(function) }
    };
    let reference_metamethods = lua.create_table()?;
    #[cfg(not(feature = "luau"))]
    reference_metamethods.raw_set("__gc", c_function(reference_gc)?)?;
    reference_metamethods.raw_set("__newindex", c_function(reference_newindex)?)?;
    reference_metamethods.raw_set("__tostring", c_function(reference_tostring)?)?;
    #[cfg(any(
        feature = "lua54",
        feature = "lua53",
        feature = "lua52",
        feature = "luajit52",
    ))]
    reference_metamethods.raw_set("__pairs", c_function(reference_pairs)?)?;
    // operators call the operator's function with the operands as they are on the stack, see
    // `super::native::reference_operator`. Lua calls them with the operands in their original order, so for `2 * v` the
    // value is on the right; `#v` goes through `len` which types can override
    for (metamethod, operator) in [
        ("__add", ScriptOperatorNames::Addition),
        ("__sub", ScriptOperatorNames::Subtraction),
        ("__mul", ScriptOperatorNames::Multiplication),
        ("__div", ScriptOperatorNames::Division),
        ("__mod", ScriptOperatorNames::Remainder),
        ("__pow", ScriptOperatorNames::Exponentiation),
        ("__unm", ScriptOperatorNames::Negation),
        ("__len", ScriptOperatorNames::Length),
    ] {
        reference_metamethods.raw_set(
            metamethod,
            c_function(reference_operator_function(operator))?,
        )?;
    }
    for (metamethod, comparison) in [("__eq", EQ), ("__lt", LT), ("__le", LE)] {
        // Safety: protected mode, pushes the comparison function of the state
        let function = unsafe {
            lua.exec_raw::<mlua::Function>((), |state| push_comparison(state, comparison))
        }?;
        reference_metamethods.raw_set(metamethod, function)?;
    }
    let builder: mlua::Function = make_builder.call((
        mlua::LightUserData(key(&KEYS[REFERENCE_MARKER])),
        mlua::LightUserData(key(&KEYS[TYPE_MARKER])),
        c_function(reference_index)?,
        c_function(type_index)?,
        reference_metamethods,
    ))?;
    // Safety: protected mode, pops the builder into the registry
    unsafe {
        lua.exec_raw::<()>(builder, |l| {
            raw_set_p(l, ffi::LUA_REGISTRYINDEX, key(&KEYS[METATABLE_BUILDER_KEY]))
        })
    }
}

/// Whether this state has the metatable at `registry_key`. `[-0, +0, -]`, needs 1 free slot.
unsafe fn has_metatable(l: *mut ffi::lua_State, registry_key: *mut c_void) -> bool {
    unsafe {
        let exists = raw_get_p(l, ffi::LUA_REGISTRYINDEX, registry_key) != ffi::LUA_TNIL;
        ffi::lua_pop(l, 1);
        exists
    }
}

/// Pushes the members the method cache of `cache_key` starts with, or nil: on LuaJIT, `iter` of `ScriptQueryBuilder`
/// references is made in Lua (see cursor.rs). `[-0, +1, m]`.
unsafe fn push_seed(l: *mut ffi::lua_State, cache_key: CacheKey) {
    #[cfg(any(feature = "luajit", feature = "luajit52"))]
    if let CacheKey::Reference { tail_type_id, .. } = cache_key
        && tail_type_id == TypeId::of::<bevy_mod_scripting_bindings::ScriptQueryBuilder>()
    {
        // Safety: the registry is a plain table, the name is interned once
        unsafe {
            ffi::lua_getfield(
                l,
                ffi::LUA_REGISTRYINDEX,
                super::view::QUERY_OVERRIDES_C.as_ptr(),
            );
        }
        return;
    }
    let _ = cache_key;
    // Safety: pushes nil
    unsafe { ffi::lua_pushnil(l) }
}

/// Pushes the metatable of `cache_key`, made if this state has none yet. `[-0, +1, e]`: protected mode only.
unsafe fn push_metatable(l: *mut ffi::lua_State, cache_key: CacheKey) {
    let registry_key = registry_key(cache_key);
    unsafe {
        // [.., mt | nil]
        if raw_get_p(l, ffi::LUA_REGISTRYINDEX, registry_key) != ffi::LUA_TNIL {
            return;
        }
        // [.., builder | nil]
        ffi::lua_pop(l, 1);
        if raw_get_p(l, ffi::LUA_REGISTRYINDEX, key(&KEYS[METATABLE_BUILDER_KEY]))
            != ffi::LUA_TFUNCTION
        {
            raise_str(
                l,
                c"this Lua state has no BMS metatables, call `bevy_mod_scripting_lua_core::install` on it",
            );
        }
        // builder(is_type, cached, seed) -> [.., mt]
        ffi::lua_pushboolean(l, matches!(cache_key, CacheKey::Type { .. }) as c_int);
        ffi::lua_pushboolean(l, (cache_key != CacheKey::Uncached) as c_int);
        push_seed(l, cache_key);
        ffi::lua_call(l, 3, 1);
        // [.., mt, mt] -> the copy goes to the registry -> [.., mt]
        ffi::lua_pushvalue(l, -1);
        raw_set_p(l, ffi::LUA_REGISTRYINDEX, registry_key);
    }
}

// ---------------------------------------------------------------- pushing

/// Makes sure the metatable of `value` exists, so pushing it ([`super::native::push_ready`]) can't raise but for
/// memory. `[-0, +0, -]`: makes it in protected mode. On LuaJIT, a component root with an overlay is a view instead,
/// see [`super::view`].
pub(crate) unsafe fn prepare_userdata(
    l: *mut ffi::lua_State,
    lua: Option<&Lua>,
    value: Userdata,
) -> Result<Ready, InteropError> {
    #[cfg(any(feature = "luajit", feature = "luajit52"))]
    if let Userdata::Reference(reference) = &value
        && super::view::view_base(reference).is_some()
    {
        // Safety: `l` is the state of the call
        let view = match lua {
            Some(lua) => super::view::prepare_view(lua, reference),
            None => unsafe { with_raw(l, |lua, _| super::view::prepare_view(lua, reference)) },
        }?;
        if let Some(view) = view {
            return Ok(Ready::View(view));
        }
    }
    // Safety: as above
    unsafe { prepare_plain_userdata(l, lua, value) }
}

/// [`prepare_userdata`] of a reference which stays a reference on LuaJIT too: what a view stands for.
#[cfg(any(feature = "luajit", feature = "luajit52"))]
pub(crate) unsafe fn prepare_reference(
    l: *mut ffi::lua_State,
    reference: ReflectReference,
) -> Result<Ready, InteropError> {
    // Safety: `l` is the state of the call
    unsafe { prepare_plain_userdata(l, None, Userdata::Reference(reference)) }
}

/// [`prepare_userdata`] without views.
unsafe fn prepare_plain_userdata(
    l: *mut ffi::lua_State,
    lua: Option<&Lua>,
    value: Userdata,
) -> Result<Ready, InteropError> {
    let key = userdata_key(&value);
    let metatable = registry_key(key);
    // Safety: `l` is the state of the call
    unsafe {
        if ffi::lua_checkstack(l, 1) == 0 {
            return Err(InteropError::str("stack overflow"));
        }
        if !has_metatable(l, metatable) {
            // Safety: protected mode, the stack guard of `exec_raw` pops the metatable
            let make = |lua: &Lua| lua.exec_raw::<()>((), |state| push_metatable(state, key));
            match lua {
                Some(lua) => make(lua),
                None => with_raw(l, |lua, _| make(lua)),
            }
            .map_err(IntoInteropError::to_bms_error)?;
        }
    }
    Ok(Ready::Userdata(value, metatable))
}

/// Pushes a new userdata holding `value`, with the metatable on the top, which it pops. `[-1, +1, m]`: a raise (no memory)
/// leaks `value`, nothing else.
///
/// ```text
/// [.., mt] -> newuserdata -> [.., mt, v] -> insert -> [.., v, mt] -> setmetatable -> [.., v]
/// ```
pub(crate) unsafe fn push_userdata(l: *mut ffi::lua_State, value: Userdata) {
    unsafe {
        let block = match value {
            Userdata::Reference(_) => new_reference_userdata(l),
            Userdata::Type(_) => {
                ffi::lua_newuserdata(l, size_of::<TypeId>() + ALIGN - 1) as *mut u8
            }
        };
        // moved in bitwise, before the metatable which drops it is set
        match value {
            Userdata::Reference(reference) => {
                (align_up(block) as *mut ReflectReference).write(reference)
            }
            Userdata::Type(type_id) => (align_up(block) as *mut TypeId).write(type_id),
        }
        ffi::lua_insert(l, -2);
        ffi::lua_setmetatable(l, -2);
    }
}

/// Pushes a new userdata for a reference and returns its block. `[-0, +1, m]`. Luau drops it through its destructor,
/// other Lua versions through `__gc`.
unsafe fn new_reference_userdata(l: *mut ffi::lua_State) -> *mut u8 {
    let size = size_of::<ReflectReference>() + ALIGN - 1;
    #[cfg(feature = "luau")]
    unsafe {
        ffi::lua_newuserdatadtor(l, size, luau_reference_dtor) as *mut u8
    }
    #[cfg(not(feature = "luau"))]
    unsafe {
        ffi::lua_newuserdata(l, size) as *mut u8
    }
}

/// Pushes `value` through mlua: a view on LuaJIT if it can be one, see [`prepare_userdata`].
fn push_value(lua: &Lua, value: Userdata) -> mlua::Result<mlua::Value> {
    #[cfg(any(feature = "luajit", feature = "luajit52"))]
    if let Userdata::Reference(reference) = &value
        && let Some(view) =
            super::view::try_view(lua, reference).map_err(crate::IntoMluaError::to_lua_error)?
    {
        return Ok(view);
    }
    let key = userdata_key(&value);
    let mut value = Some(value);
    // Safety: protected mode, a raise skips no destructor (the value is taken last), the result is the top
    unsafe {
        lua.exec_raw::<mlua::Value>((), |l| {
            push_metatable(l, key);
            if let Some(value) = value.take() {
                push_userdata(l, value);
            }
        })
    }
}

// ---------------------------------------------------------------- metamethods

#[cfg(feature = "luau")]
unsafe extern "C" fn luau_reference_dtor(_l: *mut ffi::lua_State, block: *mut c_void) {
    // Safety: references are written right after their userdata is made
    let _ = std::panic::catch_unwind(|| unsafe {
        std::ptr::drop_in_place(align_up(block as *mut u8) as *mut ReflectReference)
    });
}

/// `__gc` of references: drops the reference and takes the metatable, so a script finalizer running later finds no
/// reference. Called with `[v]`.
#[cfg(not(feature = "luau"))]
unsafe extern "C-unwind" fn reference_gc(l: *mut ffi::lua_State) -> c_int {
    unsafe {
        if let Some(reference) = marked(l, 1, REFERENCE_MARKER) {
            // a panicking drop must not unwind through the collector
            let _ = std::panic::catch_unwind(|| {
                std::ptr::drop_in_place(reference as *mut ReflectReference)
            });
            // [v, nil] -> [v], without a metatable
            ffi::lua_pushnil(l);
            ffi::lua_setmetatable(l, 1);
        }
    }
    0
}

/// The string at `idx`, if it's a UTF-8 string, borrowed from Lua (alive while it's on the stack).
unsafe fn name_at<'a>(l: *mut ffi::lua_State, idx: c_int) -> Option<&'a str> {
    unsafe {
        if ffi::lua_type(l, idx) != ffi::LUA_TSTRING {
            return None;
        }
        let mut len = 0;
        let ptr = ffi::lua_tolstring(l, idx, &mut len) as *const u8;
        std::str::from_utf8(std::slice::from_raw_parts(ptr, len)).ok()
    }
}

/// The result of an `__index` call: a function found by type (`cacheable`) comes with `true`, so a cached `__index` keeps
/// it (see `METATABLE_BUILDER`), anything else alone.
unsafe fn member_ready(
    l: *mut ffi::lua_State,
    member: ScriptValue,
    cacheable: bool,
) -> Result<Ready, InteropError> {
    match member {
        // Safety: `l` is the state of the call
        ScriptValue::Function(function) if cacheable => unsafe {
            with_raw(l, |lua, _| {
                let lua_function = native_function(lua, function)?;
                Ok::<_, mlua::Error>(Ready::Many(vec![
                    Ready::Value(mlua::Value::Function(lua_function)),
                    Ready::Boolean(true),
                ]))
            })
        }
        .map_err(IntoInteropError::to_bms_error),
        member => {
            let mut ret = LuaReturn::new();
            ret.script_value(member)?;
            // Safety: `l` is the state of the call
            unsafe { ret.prepare(l) }
        }
    }
}

/// `__index` behind the cache of references, `v.name` / `v[key]`: the member, through [`dispatch`]. Called with
/// `[v (1), key (2)]`.
unsafe extern "C-unwind" fn reference_index(l: *mut ffi::lua_State) -> c_int {
    unsafe {
        run(l, || {
            profiling::function_scope!("reference_index");
            let reference =
                reference_at(l, 1).ok_or_else(|| InteropError::str("expected a reference"))?;
            let world = ThreadWorldContainer::try_get_context()?.world;
            let name = name_at(l, 2);
            let member = match name {
                // the reference is only copied for field access
                Some(name) => {
                    dispatch::index_name(world, Cow::Borrowed(reference), name, LUA_CALLER_CONTEXT)?
                }
                None => {
                    let key = script_value_at(l, 2)?;
                    dispatch::index(world, reference.clone(), key, LUA_CALLER_CONTEXT)?
                }
            };
            // functions found by type, under a name: keys of other types are never cached
            let cacheable = name.is_some()
                && matches!(
                    member,
                    dispatch::Member::Method(_) | dispatch::Member::Function(_)
                );
            member_ready(l, member.into(), cacheable)
        })
    }
}

/// `__index` behind the cache of types, `Type.name`: the static member, through [`dispatch::static_index`]. Called with
/// `[t (1), key (2)]`.
unsafe extern "C-unwind" fn type_index(l: *mut ffi::lua_State) -> c_int {
    unsafe {
        run(l, || {
            profiling::function_scope!("type_index");
            let type_id = type_at(l, 1).ok_or_else(|| InteropError::str("expected a type"))?;
            let world = ThreadWorldContainer::try_get_context()?.world;
            let key = script_value_at(l, 2)?;
            let member = dispatch::static_index(world, type_id, key, LUA_CALLER_CONTEXT)?;
            // static members which are functions are registered for the type
            member_ready(l, member, name_at(l, 2).is_some())
        })
    }
}

/// `__newindex`, `v.name = x`. Called with `[v (1), key (2), x (3)]`.
unsafe extern "C-unwind" fn reference_newindex(l: *mut ffi::lua_State) -> c_int {
    unsafe {
        run(l, || {
            profiling::function_scope!("reference_newindex");
            let reference = reference_at(l, 1)
                .ok_or_else(|| InteropError::str("expected a reference"))?
                .clone();
            let key = script_value_at(l, 2)?;
            let value = script_value_at(l, 3)?;
            let world = ThreadWorldContainer::try_get_context()?.world;
            dispatch::set_index(world, reference, key, value, LUA_CALLER_CONTEXT)?;
            Ok(Ready::Nothing)
        })
    }
}

/// Runs `f` on the reference `[v (1)]` and returns its result.
unsafe fn with_reference(
    l: *mut ffi::lua_State,
    f: impl FnOnce(
        bevy_mod_scripting_bindings::WorldGuard<'static>,
        ReflectReference,
    ) -> Result<ScriptValue, InteropError>,
) -> c_int {
    unsafe {
        run(l, || {
            let reference = reference_at(l, 1)
                .ok_or_else(|| InteropError::str("expected a reference"))?
                .clone();
            let world = ThreadWorldContainer::try_get_context()?.world;
            let mut ret = LuaReturn::new();
            ret.script_value(f(world, reference)?)?;
            ret.prepare(l)
        })
    }
}

/// `__tostring`. Called with `[v (1)]`.
unsafe extern "C-unwind" fn reference_tostring(l: *mut ffi::lua_State) -> c_int {
    unsafe {
        with_reference(l, |world, reference| {
            dispatch::display(world, reference, LUA_CALLER_CONTEXT)
                .map(|text| ScriptValue::String(text.into()))
        })
    }
}

/// `__pairs`, the iterator of the value. Called with `[v (1)]`.
#[cfg(any(
    feature = "lua54",
    feature = "lua53",
    feature = "lua52",
    feature = "luajit52",
))]
unsafe extern "C-unwind" fn reference_pairs(l: *mut ffi::lua_State) -> c_int {
    unsafe {
        with_reference(l, |world, reference| {
            dispatch::iter(world, reference, LUA_CALLER_CONTEXT)
        })
    }
}

#[cfg(test)]
mod test {
    use std::sync::Arc;

    use bevy_ecs::{reflect::AppTypeRegistry, world::World};
    use bevy_mod_scripting_bindings::{
        CurrentScriptAttachment, EnumVariantRef, R, ScriptTypeRegistration, WorldExtensions,
        function::namespace::NamespaceBuilder,
    };
    use bevy_mod_scripting_world::WorldAccessGuard;

    use super::*;

    #[derive(bevy_reflect::Reflect, Clone, Default)]
    struct P {
        x: f32,
    }

    #[derive(bevy_reflect::Reflect, Clone, Default)]
    struct Q {
        x: f32,
    }

    /// `P.get` and `P.make` return `x * scale` and `scale * a`, `Q`'s ten times that.
    fn register(world: &mut World, scale: f32) {
        world
            .get_resource_or_init::<AppTypeRegistry>()
            .write()
            .register::<P>();
        world.resource::<AppTypeRegistry>().write().register::<Q>();
        NamespaceBuilder::<P>::new(world)
            .register("get", move |v: R<P>| v.x * scale)
            .register("make", move |a: f32| a * scale)
            .register("add", |v: R<P>, a: f32| v.x + a);
        NamespaceBuilder::<Q>::new(world)
            .register("get", move |v: R<Q>| v.x * scale * 10.0)
            .register("make", move |a: f32| a * scale * 10.0);
    }

    /// Runs `f` with the world of scripts set.
    fn with_world(world: &mut World, f: impl FnOnce()) {
        let cache = WorldAccessGuard::setup_cache(world, CurrentScriptAttachment::empty());
        WorldAccessGuard::with_static_guard(world, cache, |_| f());
    }

    fn new_lua() -> Lua {
        let lua = Lua::new();
        crate::install(&lua).unwrap();
        lua
    }

    fn set(lua: &Lua, name: &str, value: impl IntoLua) {
        lua.globals().set(name, value).unwrap();
    }

    fn run(lua: &Lua, code: &str) {
        lua.load(code).exec().unwrap();
    }

    /// The metatables of two userdata are the same table.
    fn same_metatable(lua: &Lua, a: &str, b: &str) -> bool {
        let a: mlua::Value = lua.globals().get(a).unwrap();
        let b: mlua::Value = lua.globals().get(b).unwrap();
        // Safety: reads the metatables of the two pushed values
        unsafe {
            lua.exec_raw::<bool>((a, b), |l| {
                ffi::lua_getmetatable(l, -2);
                ffi::lua_getmetatable(l, -2);
                let same = ffi::lua_rawequal(l, -1, -2);
                ffi::lua_settop(l, 0);
                ffi::lua_pushboolean(l, same);
            })
        }
        .unwrap()
    }

    fn type_registration<T: 'static>(world: &World) -> ReflectReference {
        let registration = world
            .resource::<AppTypeRegistry>()
            .read()
            .get(TypeId::of::<T>())
            .cloned()
            .unwrap();
        ReflectReference::new_allocated(ScriptTypeRegistration::new(Arc::new(registration)))
    }

    /// Methods and statics of types are cached by the state on first use: functions registered afterwards are only seen by
    /// new states. Fields are read every time. References of one type share a metatable, other types have their own.
    #[test]
    fn functions_are_cached_per_type_and_fields_are_not() {
        let mut world = World::default();
        register(&mut world, 1.0);
        let lua = new_lua();
        with_world(&mut world, || {
            set(
                &lua,
                "p",
                LuaReflectReference(ReflectReference::new_allocated(P { x: 1.0 })),
            );
            set(
                &lua,
                "p2",
                LuaReflectReference(ReflectReference::new_allocated(P { x: 3.0 })),
            );
            set(
                &lua,
                "q",
                LuaReflectReference(ReflectReference::new_allocated(Q { x: 2.0 })),
            );
            set(&lua, "P", LuaTypeRef(TypeId::of::<P>()));
            run(
                &lua,
                r#"
                for _ = 1, 2 do
                    assert(p:get() == 1 and p2:get() == 3, "methods of P")
                    assert(q:get() == 20, "Q's method of the same name")
                    assert(P.make(2) == 2, "statics of the type P")
                end
                p.x = 5
                assert(p.x == 5 and p:get() == 5, "fields are read, not cached")
                assert(p + 1 == 6, "operators")
                "#,
            );
            assert!(same_metatable(&lua, "p", "p2"), "one metatable per type");
            assert!(!same_metatable(&lua, "p", "q"), "and per type");
            assert!(!same_metatable(&lua, "p", "P"), "types have their own");
        });

        // registered again, scaled by -1
        register(&mut world, -1.0);
        with_world(&mut world, || {
            run(
                &lua,
                "assert(p:get() == 5 and P.make(2) == 2, 'the functions cached first')",
            );
            let new_state = new_lua();
            set(
                &new_state,
                "p",
                lua.globals().get::<LuaReflectReference>("p").unwrap(),
            );
            set(&new_state, "P", LuaTypeRef(TypeId::of::<P>()));
            run(
                &new_state,
                "assert(p:get() == -5 and P.make(2) == -2, 'new states see new functions')",
            );
        });
    }

    /// Type registrations (`P` from `import_namespace`) and enum variants share their type, their functions are cached per
    /// type they stand for.
    #[test]
    fn functions_are_cached_per_represented_type() {
        let mut world = World::default();
        register(&mut world, 1.0);
        let registrations = (
            type_registration::<P>(&world),
            type_registration::<Q>(&world),
        );
        let variants = [TypeId::of::<P>(), TypeId::of::<Q>()].map(|type_id| {
            ReflectReference::new_allocated(EnumVariantRef {
                type_id,
                variant_index: 0,
            })
        });
        let lua = new_lua();
        with_world(&mut world, || {
            set(&lua, "rp", LuaReflectReference(registrations.0));
            set(&lua, "rq", LuaReflectReference(registrations.1));
            let [vp, vq] = variants;
            set(&lua, "vp", LuaReflectReference(vp));
            set(&lua, "vq", LuaReflectReference(vq));
            run(
                &lua,
                r#"
                for _ = 1, 2 do
                    assert(rp.make(1) == 1 and rq.make(1) == 10, "statics of the represented type")
                    assert(vp.make(1) == 1 and vq.make(1) == 10, "functions of the variant's enum")
                end
                "#,
            );
            assert!(
                !same_metatable(&lua, "rp", "rq"),
                "a metatable per represented type"
            );
            assert!(
                !same_metatable(&lua, "vp", "vq"),
                "a metatable per variant's enum"
            );
        });
    }

    /// References and types convert to and from script values as themselves, other userdata aren't taken for them, and
    /// scripts can't reach their metatables.
    #[test]
    fn userdata_round_trip_and_others_are_rejected() {
        struct Other;
        impl mlua::UserData for Other {}

        let mut world = World::default();
        register(&mut world, 1.0);
        let lua = new_lua();
        with_world(&mut world, || {
            let reference = ReflectReference::new_allocated(P { x: 1.0 });
            let value = LuaReflectReference(reference.clone())
                .into_lua(&lua)
                .unwrap();
            assert_eq!(
                LuaReflectReference::from_lua(value.clone(), &lua)
                    .unwrap()
                    .0,
                reference
            );
            let script_value =
                super::super::script_value::LuaScriptValue::from_lua(value.clone(), &lua)
                    .unwrap()
                    .0;
            assert!(matches!(script_value, ScriptValue::Reference(r) if r == reference));
            assert!(
                LuaTypeRef::from_lua(value.clone(), &lua).is_err(),
                "a reference isn't a type"
            );

            let type_ref = LuaTypeRef(TypeId::of::<P>()).into_lua(&lua).unwrap();
            assert_eq!(
                LuaTypeRef::from_lua(type_ref.clone(), &lua).unwrap().0,
                TypeId::of::<P>()
            );
            assert!(
                LuaReflectReference::from_lua(type_ref, &lua).is_err(),
                "a type isn't a reference"
            );

            let other = lua.create_userdata(Other).unwrap();
            assert!(
                LuaReflectReference::from_lua(mlua::Value::UserData(other.clone()), &lua).is_err()
            );
            set(&lua, "other", other);
            set(&lua, "p", value);
            run(
                &lua,
                r#"
                assert(getmetatable(p) == false, "hidden metatable")
                assert(not pcall(function() return p.get(other) end), "other userdata aren't references")
                "#,
            );
        });
    }
}
