//! References to reflected values ([`ScriptValue::Reference`]) and types ([`ScriptValue::Type`]) in Lua: raw userdata with
//! one metatable per [`CacheKey`], whose `__index` caches functions in a Lua table the first time they're looked up.
//!
//! ```text
//! v:length()   1st: __index (Lua) -> cache["length"] is nil -> reference_index (C) -> dispatch -> cache["length"] = f
//!              then: __index (Lua) -> cache["length"], no C call
//! v.x          fields aren't cached: always reference_index, which reads the value
//! Vec3.new     the same through type_index, cached per type
//! ```
//!
//! What a member is depends on the value's type, the key: a reference's tail type, plus the type a type registration stands
//! for (`Vec3.new` on the `Vec3` of `import_namespace`); a type itself for [`ScriptValue::Type`]. Only functions found by
//! that type are cached ([`dispatch::Member::Method`], [`dispatch::Member::Function`]): functions registered, replaced or
//! removed after a state cached one aren't seen by it. [`EnumVariantRef`]s, whose members depend on the variant, and
//! references whose type can't be read get a metatable without a cache.
//!
//! Userdata are told apart by a marker in their metatable, which scripts can't reach (`__metatable` is `false`). The stack
//! notation is the one of [`super::native`].
#![allow(unsafe_code)]

use std::{any::TypeId, borrow::Cow, ffi::c_void, os::raw::c_int, sync::Mutex};

use bevy_mod_scripting_bindings::{
    EnumVariantRef, ReflectReference, ScriptValue, dispatch, error::InteropError,
    native::ReturnSink, world_extensions::represented_type_id,
};
use bevy_mod_scripting_bindings_domain::ScriptOperatorNames;
use bevy_mod_scripting_world::ThreadWorldContainer;
use bevy_platform::collections::HashMap;
use mlua::{FromLua, IntoLua, Lua, ffi};

use super::native::{
    EQ, LE, LT, LuaReturn, Ready, at_index, key, push_comparison, raw_get_p, raw_set_p,
    reference_operator_function, run, script_value_at, with_raw,
};
use super::script_value::{LUA_CALLER_CONTEXT, registered_function_into_lua};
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

/// Their addresses mark the metatables of references (0) and types (1), and key the function making `__index` closures in
/// the registry (2), see [`install`]
static KEYS: [u8; 3] = [0; 3];
const REFERENCE_MARKER: usize = 0;
const TYPE_MARKER: usize = 1;
const INDEX_FACTORY: usize = 2;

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
    /// A reference: its tail type, and the type it stands for if it's a type registration.
    Reference(TypeId, Option<TypeId>),
    /// A reference whose members depend on its value ([`EnumVariantRef`]) or whose type can't be read: nothing cached.
    Uncached,
    /// A type.
    Type(TypeId),
}

/// The registry key of the metatable of `key`, in every Lua state: the address of a byte allocated once per key.
pub(crate) fn registry_key(key: CacheKey) -> *mut c_void {
    static ADDRESSES: Mutex<Option<HashMap<CacheKey, &'static u8>>> = Mutex::new(None);
    let mut addresses = ADDRESSES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let address: &'static u8 = addresses
        .get_or_insert_with(HashMap::default)
        .entry(key)
        .or_insert_with(|| Box::leak(Box::new(0u8)));
    address as *const u8 as *mut c_void
}

/// The key of a reference, read through the world of the running script (its tail type may need the value's path).
pub(crate) fn reference_key(reference: &ReflectReference) -> CacheKey {
    let Ok(context) = ThreadWorldContainer::try_get_context() else {
        return CacheKey::Uncached;
    };
    let world = context.world;
    match reference.tail_type_id(world.clone()) {
        Ok(Some(type_id)) if type_id != TypeId::of::<EnumVariantRef>() => {
            CacheKey::Reference(type_id, represented_type_id(&world, reference, type_id))
        }
        _ => CacheKey::Uncached,
    }
}

fn userdata_key(value: &Userdata) -> CacheKey {
    match value {
        Userdata::Reference(reference) => reference_key(reference),
        Userdata::Type(type_id) => CacheKey::Type(*type_id),
    }
}

/// Makes the function making cached `__index` closures in a new state, see [`crate::install`]. States without it make
/// metatables without a cache.
pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    // the cache is a table without a metatable: `cache[key]` is a raw get
    let factory: mlua::Function = lua
        .load(
            r#"
            return function(cache, slow)
                return function(self, key)
                    local member = cache[key]
                    if member ~= nil then
                        return member
                    end
                    return slow(self, key)
                end
            end
            "#,
        )
        .set_name("=bms_index")
        .eval()?;
    // Safety: protected mode, pops the function into the registry
    unsafe {
        lua.exec_raw::<()>(factory, |l| {
            raw_set_p(l, ffi::LUA_REGISTRYINDEX, key(&KEYS[INDEX_FACTORY]))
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

/// Pushes the metatable of `key`, made if this state has none yet. `[-0, +1, m]`: protected mode only.
unsafe fn push_metatable(l: *mut ffi::lua_State, key: CacheKey) {
    let registry_key = registry_key(key);
    unsafe {
        // [.., mt | nil]
        if raw_get_p(l, ffi::LUA_REGISTRYINDEX, registry_key) != ffi::LUA_TNIL {
            return;
        }
        ffi::lua_pop(l, 1);
        build_metatable(l, key);
        // [.., mt, mt] -> the copy goes to the registry -> [.., mt]
        ffi::lua_pushvalue(l, -1);
        raw_set_p(l, ffi::LUA_REGISTRYINDEX, registry_key);
    }
}

/// Makes the metatable of `key`. `[-0, +1, m]`: protected mode only. Every step leaves `[.., mt]`.
unsafe fn build_metatable(l: *mut ffi::lua_State, key: CacheKey) {
    let (marker, name, index): (_, _, ffi::lua_CFunction) = match key {
        CacheKey::Type(_) => (TYPE_MARKER, c"BMS type", type_index),
        _ => (REFERENCE_MARKER, c"BMS reference", reference_index),
    };
    unsafe {
        ffi::lua_createtable(l, 0, 20);
        // scripts can't get or change it
        ffi::lua_pushboolean(l, 0);
        ffi::lua_setfield(l, -2, c"__metatable".as_ptr());
        ffi::lua_pushstring(l, name.as_ptr());
        ffi::lua_setfield(l, -2, c"__name".as_ptr());
        ffi::lua_pushboolean(l, 1);
        raw_set_p(l, -2, super::native::key(&KEYS[marker]));

        // [.., mt, factory | nil]
        let cached = key != CacheKey::Uncached
            && raw_get_p(
                l,
                ffi::LUA_REGISTRYINDEX,
                super::native::key(&KEYS[INDEX_FACTORY]),
            ) == ffi::LUA_TFUNCTION;
        if cached {
            // [.., mt, factory, cache, cache] -> closure of `index` over a copy -> [.., mt, factory, cache, slow]
            ffi::lua_createtable(l, 0, 8);
            ffi::lua_pushvalue(l, -1);
            ffi::lua_pushcclosure(l, index, 1);
            // factory(cache, slow) -> [.., mt, __index]
            ffi::lua_call(l, 2, 1);
        } else {
            if key != CacheKey::Uncached {
                // [.., mt, nil] -> [.., mt]
                ffi::lua_pop(l, 1);
            }
            ffi::lua_pushcfunction(l, index);
        }
        ffi::lua_setfield(l, -2, c"__index".as_ptr());

        if matches!(key, CacheKey::Type(_)) {
            return;
        }
        #[cfg(not(feature = "luau"))]
        {
            ffi::lua_pushcfunction(l, reference_gc);
            ffi::lua_setfield(l, -2, c"__gc".as_ptr());
        }
        ffi::lua_pushcfunction(l, reference_newindex);
        ffi::lua_setfield(l, -2, c"__newindex".as_ptr());
        ffi::lua_pushcfunction(l, reference_tostring);
        ffi::lua_setfield(l, -2, c"__tostring".as_ptr());
        #[cfg(any(
            feature = "lua54",
            feature = "lua53",
            feature = "lua52",
            feature = "luajit52",
        ))]
        {
            ffi::lua_pushcfunction(l, reference_pairs);
            ffi::lua_setfield(l, -2, c"__pairs".as_ptr());
        }
        // operators call the operator's function with the operands as they are on the stack, see
        // `super::native::reference_operator`. Lua calls them with the operands in their original order, so for `2 * v`
        // the value is on the right; `#v` goes through `len` which types can override
        for (metamethod, operator) in [
            (c"__add", ScriptOperatorNames::Addition),
            (c"__sub", ScriptOperatorNames::Subtraction),
            (c"__mul", ScriptOperatorNames::Multiplication),
            (c"__div", ScriptOperatorNames::Division),
            (c"__mod", ScriptOperatorNames::Remainder),
            (c"__pow", ScriptOperatorNames::Exponentiation),
            (c"__unm", ScriptOperatorNames::Negation),
            (c"__len", ScriptOperatorNames::Length),
        ] {
            ffi::lua_pushcfunction(l, reference_operator_function(operator));
            ffi::lua_setfield(l, -2, metamethod.as_ptr());
        }
        // one function per comparison and state: Lua 5.1, LuaJIT and Luau only compare operands sharing it, and references
        // of different types have different metatables
        for (metamethod, comparison) in [(c"__eq", EQ), (c"__lt", LT), (c"__le", LE)] {
            push_comparison(l, comparison);
            ffi::lua_setfield(l, -2, metamethod.as_ptr());
        }
    }
}

// ---------------------------------------------------------------- pushing

/// Makes sure the metatable of `value` exists, so pushing it ([`super::native::push_ready`]) can't raise but for
/// memory. `[-0, +0, -]`: makes it in protected mode.
pub(crate) unsafe fn prepare_userdata(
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

/// Pushes `value` through mlua.
fn push_value(lua: &Lua, value: Userdata) -> mlua::Result<mlua::Value> {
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

/// The result of an `__index` call. A function found by type (`cache_as` is its name) is cached in upvalue 1 of the
/// running `__index`, when that's a cache.
unsafe fn member_ready(
    l: *mut ffi::lua_State,
    member: ScriptValue,
    cache_as: Option<&str>,
) -> Result<Ready, InteropError> {
    let (ScriptValue::Function(function), Some(name)) = (&member, cache_as) else {
        let mut ret = LuaReturn::new();
        ret.script_value(member)?;
        // Safety: `l` is the state of the call
        return unsafe { ret.prepare(l) };
    };
    // Safety: `l` is the state of the call, upvalue 1 is the cache if it's a table
    unsafe {
        let cached = ffi::lua_type(l, ffi::lua_upvalueindex(1)) == ffi::LUA_TTABLE;
        with_raw(l, |lua, raw| {
            let lua_function = registered_function_into_lua(lua, function.clone())?;
            if cached {
                at_index::<mlua::Table>(raw, l, ffi::lua_upvalueindex(1))?
                    .raw_set(name, lua_function.clone())?;
            }
            Ok::<_, mlua::Error>(Ready::Value(lua_function))
        })
    }
    .map_err(IntoInteropError::to_bms_error)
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
            let cache_as = match member {
                dispatch::Member::Method(_) | dispatch::Member::Function(_) => name,
                dispatch::Member::Static(_) => None,
            };
            member_ready(l, member.into(), cache_as)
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
            member_ready(l, member, name_at(l, 2))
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
        CurrentScriptAttachment, R, ScriptTypeRegistration, WorldExtensions,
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

    /// Type registrations (`P` from `import_namespace`) share their type, their statics are cached per type they stand for.
    /// The members of enum variants depend on the variant, they aren't cached.
    #[test]
    fn statics_are_cached_per_represented_type_and_variant_refs_are_not_cached() {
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
                same_metatable(&lua, "vp", "vq"),
                "variants share the uncached metatable"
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
