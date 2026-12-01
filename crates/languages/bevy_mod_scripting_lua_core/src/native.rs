//! Typed calls in Lua, see [`bevy_mod_scripting_bindings::native`].
//!
//! Registered functions are raw C closures ([`native_function`]) reading their arguments straight off the stack
//! ([`LuaArgs`]): numbers and booleans without mlua, anything else through it. Arguments stay on the stack for the whole call,
//! so the values borrowed from them can't be collected.
//!
//! Lua errors are `longjmp`s (C++ exceptions on Luau), which must not skip Rust destructors. So every Lua API call which can
//! raise runs while no Rust value with a destructor is alive in the frames it would skip: in protected mode (making
//! function holders, through mlua's `exec_raw`, which only borrow what they push), or after every Rust value of the call is
//! gone: results are kept as plain values ([`Ready`]) and pushed last, errors are raised last.
//!
//! Finalizers leave tombstones: a collected function holder is marked dead, so a script finalizer running afterwards gets an
//! error instead of a freed function.
//!
//! # Reading the stack code
//!
//! - **Bottom and top**: the bottom of a C function's stack is its first argument, index `1`. The top is the last value
//!   pushed. Diagrams list the stack bottom → top, left to right, `..` being values below which the code doesn't touch:
//!   ```text
//!   [v, key, mt]   v at 1 (the bottom), mt at 3 = -1 (the top)
//!   ```
//! - **Absolute indices** are positive, counted up from the bottom: they keep pointing at the same value when values are
//!   pushed or popped above it. **Relative indices** are negative, counted down from the top (`-1` = the top, `-2` = just
//!   below it): they move with every push and pop. Helpers taking an index and pushing before using it turn it absolute
//!   first (`lua_absindex`).
//! - **Pseudo-indices** aren't on the stack: `LUA_REGISTRYINDEX` (the registry table) and `lua_upvalueindex(n)` (upvalue
//!   `n` of the running C closure).
//! - **Effects** are written like the Lua manual's: `[-o, +p, x]` pops `o` values, pushes `p`, and `x` is `-` (never
//!   raises), `m` (raises on memory errors only) or `e` (raises any error). Every function which can raise must be called
//!   where raising skips no Rust destructor, see above.
//! - **Room**: a C function starts with `LUA_MINSTACK` (20) free slots. Code which may push more, or runs on a stack it
//!   didn't get called on, calls `lua_checkstack` first.
#![allow(unsafe_code)]

use std::{
    ffi::c_void,
    mem::ManuallyDrop,
    os::raw::c_int,
    panic::{AssertUnwindSafe, catch_unwind},
};

use bevy_mod_scripting_bindings::{
    DynamicScriptFunction, InteropError, ScriptValue, VariadicTuple, dispatch,
    native::{ArgSource, ReturnSink},
};
use bevy_mod_scripting_bindings_domain::ScriptOperatorNames;
use bevy_mod_scripting_world::ThreadWorldContainer;
use mlua::{FromLua, IntoLua, Lua, ffi, state::RawLua};

use super::reference::Userdata;
use super::script_value::{LUA_CALLER_CONTEXT, LuaScriptValue, add_call_location};
use crate::{IntoInteropError, IntoMluaError};

/// Its address keys the metatable of function holders in the registry
static HOLDER_METATABLE: u8 = 0;

pub(crate) fn key(p: &'static u8) -> *mut c_void {
    p as *const u8 as *mut c_void
}

/// Pushes `t[p]`, `t` being the table at `idx` (any index, pseudo-indices included), and returns its type.
/// `[-0, +1, -]`: raw gets don't raise.
///
/// ```text
/// [.., t, ..]  ->  [.., t, .., t[p]]
/// ```
pub(crate) unsafe fn raw_get_p(l: *mut ffi::lua_State, idx: c_int, p: *mut c_void) -> c_int {
    unsafe {
        let idx = ffi::lua_absindex(l, idx);
        ffi::lua_pushlightuserdata(l, p);
        ffi::lua_rawget(l, idx)
    }
}

/// `t[p] = v`, `t` being the table at `idx` and `v` the top, which is popped. `[-1, +0, m]`: protected mode only.
///
/// ```text
/// [.., t, .., v]  ->  [.., t, ..]
/// ```
pub(crate) unsafe fn raw_set_p(l: *mut ffi::lua_State, idx: c_int, p: *mut c_void) {
    unsafe {
        // absolute: the push below would shift a relative index
        let idx = ffi::lua_absindex(l, idx);
        ffi::lua_pushlightuserdata(l, p); // [.., t, .., v, p]
        ffi::lua_insert(l, -2); // [.., t, .., p, v]
        ffi::lua_rawset(l, idx); // [.., t, ..]
    }
}

/// The alignment of holders, Lua only guarantees its own maximum alignment for userdata, so blocks are allocated with room
/// to round up to it.
const ALIGN: usize = align_of::<Holder>();

fn align_up(block: *mut u8) -> *mut u8 {
    let padding = (ALIGN - (block as usize & (ALIGN - 1))) & (ALIGN - 1);
    block.wrapping_add(padding)
}

/// Runs `f` with mlua's view of the state and the stack it works on, which may be another thread than `l`'s.
///
/// mlua's stack (`raw.state()`) is NOT `l`'s when `l` is a coroutine: indices of `l` must not be used on it, values are
/// moved between the two with `lua_xmove`, see [`at_index`] and [`push_with_mlua`].
pub(crate) unsafe fn with_raw<R>(l: *mut ffi::lua_State, f: impl FnOnce(&Lua, &RawLua) -> R) -> R {
    // Safety: every state BMS calls into is made by mlua, which outlives the call
    let lua = unsafe { Lua::get_or_init_from_ptr(l) };
    lua.exec_raw_lua(|raw| f(lua, raw))
}

/// The value at `idx` of `l` as a script value through mlua.
unsafe fn value_at(
    raw: &RawLua,
    l: *mut ffi::lua_State,
    idx: c_int,
) -> Result<ScriptValue, InteropError> {
    unsafe { at_index::<LuaScriptValue>(raw, l, idx) }
        .map(|v| v.0)
        .map_err(IntoInteropError::to_bms_error)
}

/// The value at `idx` of `l` converted by mlua, which works on the stack of `raw`'s state. `[-0, +0, m]` on `l`.
///
/// When mlua's stack isn't `l`'s, the value is copied over for the conversion:
/// ```text
/// l:     [.., v, ..]  -> pushvalue -> [.., v, .., v]  -> xmove -> [.., v, ..]
/// state: [..]                                         -> xmove -> [.., v]  -> converted, popped -> [..]
/// ```
unsafe fn at_index<T: FromLua>(
    raw: &RawLua,
    l: *mut ffi::lua_State,
    idx: c_int,
) -> mlua::Result<T> {
    unsafe {
        // absolute: `l`'s top changes below
        let idx = ffi::lua_absindex(l, idx);
        let state = raw.state();
        if state == l {
            T::from_stack(idx, raw)
        } else if ffi::lua_checkstack(state, 1) == 0 {
            Err(mlua::Error::StackError)
        } else {
            ffi::lua_pushvalue(l, idx);
            ffi::lua_xmove(l, state, 1);
            // the top of mlua's stack
            let value = T::from_stack(-1, raw);
            ffi::lua_pop(state, 1);
            value
        }
    }
}

/// Pushes the `n` values `push` pushes on mlua's stack onto `l`, returns `n`. `[-0, +n, m]` on `l`.
///
/// ```text
/// state: [..] -> push -> [.., r1 .. rn]  -> xmove (if another stack) -> [..]
/// l:     [..]                            -> xmove (if another stack) -> [.., r1 .. rn]
/// ```
unsafe fn push_with_mlua(
    l: *mut ffi::lua_State,
    push: impl FnOnce(&Lua, &RawLua) -> mlua::Result<c_int>,
) -> mlua::Result<c_int> {
    unsafe {
        with_raw(l, |lua, raw| {
            let state = raw.state();
            let n = push(lua, raw)?;
            if state != l {
                ffi::lua_xmove(state, l, n);
            }
            Ok(n)
        })
    }
}

/// The arguments of a typed call: `len` values of the C function's stack from the absolute index `first` up.
///
/// ```text
/// [.., arg 0 (first), arg 1 (first + 1), .., arg len-1 (first + len - 1)]
/// ```
/// Argument `i` (0-based, as [`ArgSource`] counts) is at absolute index `first + i`, see [`LuaArgs::idx`]. Nothing is pushed
/// or popped below them during the call, so the indices stay valid.
pub(crate) struct LuaArgs<'a> {
    l: *mut ffi::lua_State,
    /// absolute index of argument 0
    first: c_int,
    len: usize,
    /// mlua, locked once for the call when an argument goes the slow way (else locked if one does anyway)
    raw: Option<&'a RawLua>,
}

impl LuaArgs<'_> {
    /// The absolute stack index of argument `i` (0-based).
    fn idx(&self, i: usize) -> c_int {
        self.first + i as c_int
    }
}

// Safety: scalars are read from the values on the stack, as they are
unsafe impl ArgSource for LuaArgs<'_> {
    fn len(&self) -> usize {
        self.len
    }

    fn number(&self, i: usize) -> Option<f64> {
        // Safety: the index is on the stack
        unsafe {
            (ffi::lua_type(self.l, self.idx(i)) == ffi::LUA_TNUMBER)
                .then(|| ffi::lua_tonumber(self.l, self.idx(i)))
        }
    }

    fn integer(&self, i: usize) -> Option<i64> {
        #[cfg(any(feature = "lua54", feature = "lua53", feature = "luau"))]
        // Safety: the index is on the stack
        unsafe {
            (ffi::lua_isinteger(self.l, self.idx(i)) != 0)
                .then(|| ffi::lua_tointeger(self.l, self.idx(i)) as i64)
        }
        #[cfg(not(any(feature = "lua54", feature = "lua53", feature = "luau")))]
        {
            let _ = i;
            None
        }
    }

    fn boolean(&self, i: usize) -> Option<bool> {
        // Safety: the index is on the stack
        unsafe {
            (ffi::lua_type(self.l, self.idx(i)) == ffi::LUA_TBOOLEAN)
                .then(|| ffi::lua_toboolean(self.l, self.idx(i)) != 0)
        }
    }

    fn script_value(&self, i: usize) -> Result<ScriptValue, InteropError> {
        // Safety: the index is on the stack
        unsafe {
            match self.raw {
                Some(raw) => value_at(raw, self.l, self.idx(i)),
                None => script_value_at(self.l, self.idx(i)),
            }
        }
    }
}

/// The value at `idx` as a script value: references and types read off their userdata, anything else through mlua.
/// `[-0, +0, m]`.
pub(crate) unsafe fn script_value_at(
    l: *mut ffi::lua_State,
    idx: c_int,
) -> Result<ScriptValue, InteropError> {
    // Safety: the index is on the stack
    unsafe {
        match bms_value_at(l, idx) {
            Some(value) => Ok(value),
            None => with_raw(l, |_, raw| value_at(raw, l, idx)),
        }
    }
}

/// The value at `idx` if it's one of ours: a reference or type (userdata), or on LuaJIT a view or value (cdata, which
/// stand for references). `[-0, +0, -]`.
pub(crate) unsafe fn bms_value_at(l: *mut ffi::lua_State, idx: c_int) -> Option<ScriptValue> {
    // Safety: the index is on the stack, the lookups need 2 free slots
    unsafe {
        match ffi::lua_type(l, idx) {
            ffi::LUA_TUSERDATA if ffi::lua_checkstack(l, 2) != 0 => {
                super::reference::userdata_at(l, idx)
            }
            #[cfg(any(feature = "luajit", feature = "luajit52"))]
            ffi::LUA_TCDATA => super::view::view_reference_at(l, idx),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------- results

enum Pending {
    Nothing,
    Number(f64),
    Integer(i64),
    Boolean(bool),
    Value(ScriptValue),
}

/// The result of a typed call, kept until the call is over, see [`LuaReturn::prepare`].
pub(crate) struct LuaReturn {
    pending: Pending,
}

impl LuaReturn {
    pub(crate) fn new() -> Self {
        Self {
            pending: Pending::Nothing,
        }
    }

    /// Makes what pushing the result needs (mlua values, metatables), while Rust values may still be around.
    /// `[-0, +0, -]`.
    pub(crate) unsafe fn prepare(self, l: *mut ffi::lua_State) -> Result<Ready, InteropError> {
        // Safety: `l` is the state of the call
        unsafe {
            match self.pending {
                // references and types are pushed as they are, without mlua once their metatable exists
                Pending::Value(ScriptValue::Reference(reference)) => {
                    super::reference::prepare_userdata(l, None, Userdata::Reference(reference))
                }
                Pending::Value(ScriptValue::Type(type_id)) => {
                    super::reference::prepare_userdata(l, None, Userdata::Type(type_id))
                }
                // only other script values need mlua
                Pending::Value(_) => with_raw(l, |lua, _| self.prepare_with(l, lua)),
                _ => self.prepare_plain(),
            }
        }
    }

    /// [`Self::prepare`] of results which aren't script values: no mlua needed.
    fn prepare_plain(self) -> Result<Ready, InteropError> {
        Ok(match self.pending {
            Pending::Nothing | Pending::Value(_) => Ready::Nothing,
            Pending::Number(n) => Ready::Number(n),
            Pending::Integer(i) => Ready::Integer(i),
            Pending::Boolean(b) => Ready::Boolean(b),
        })
    }

    /// [`Self::prepare`] with mlua already at hand.
    unsafe fn prepare_with(self, l: *mut ffi::lua_State, lua: &Lua) -> Result<Ready, InteropError> {
        Ok(match self.pending {
            // Safety: `l` is the state of the call
            Pending::Value(ScriptValue::Reference(reference)) => unsafe {
                super::reference::prepare_userdata(l, Some(lua), Userdata::Reference(reference))?
            },
            Pending::Value(ScriptValue::Type(type_id)) => unsafe {
                super::reference::prepare_userdata(l, Some(lua), Userdata::Type(type_id))?
            },
            // a tuple is several values (i.e. a query row), each prepared like a single result
            Pending::Value(ScriptValue::Tuple(VariadicTuple(values))) => {
                let mut items = Vec::with_capacity(values.len());
                // Safety: `l` is the state of the call
                unsafe { prepare_many(l, lua, values, &mut items)? };
                Ready::Many(items)
            }
            Pending::Value(value) => Ready::Value(
                LuaScriptValue(value)
                    .into_lua(lua)
                    .map_err(IntoInteropError::to_bms_error)?,
            ),
            _ => return self.prepare_plain(),
        })
    }
}

/// Prepares the values of a tuple result into `items`, one each, a last value which is a tuple again spread into its
/// values (as `MultiLuaScriptValue` does). `[-0, +0, -]`.
unsafe fn prepare_many(
    l: *mut ffi::lua_State,
    lua: &Lua,
    values: impl IntoIterator<Item = ScriptValue, IntoIter: ExactSizeIterator>,
    items: &mut Vec<Ready>,
) -> Result<(), InteropError> {
    let mut values = values.into_iter();
    while let Some(value) = values.next() {
        // Safety: `l` is the state of the call
        let item = unsafe {
            match value {
                ScriptValue::Tuple(VariadicTuple(inner)) if values.len() == 0 => {
                    return prepare_many(l, lua, inner, items);
                }
                ScriptValue::Reference(reference) => super::reference::prepare_userdata(
                    l,
                    Some(lua),
                    Userdata::Reference(reference),
                )?,
                ScriptValue::Type(type_id) => {
                    super::reference::prepare_userdata(l, Some(lua), Userdata::Type(type_id))?
                }
                value => Ready::Value(
                    LuaScriptValue(value)
                        .into_lua(lua)
                        .map_err(IntoInteropError::to_bms_error)?,
                ),
            }
        };
        items.push(item);
    }
    Ok(())
}

// Safety: keeps exactly the value it's given, until it's pushed
unsafe impl ReturnSink for LuaReturn {
    fn unit(&mut self) {}

    fn number(&mut self, n: f64) {
        self.pending = Pending::Number(n);
    }

    fn integer(&mut self, i: i64) {
        self.pending = Pending::Integer(i);
    }

    fn boolean(&mut self, b: bool) {
        self.pending = Pending::Boolean(b);
    }

    fn script_value(&mut self, value: ScriptValue) -> Result<(), InteropError> {
        self.pending = Pending::Value(value);
        Ok(())
    }
}

/// A result ready to be pushed, see [`push_ready`].
pub(crate) enum Ready {
    Nothing,
    Number(f64),
    Integer(i64),
    Boolean(bool),
    Value(mlua::Value),
    /// Several results, i.e. a tuple's values
    Many(Vec<Ready>),
    /// A reference or type, and the registry key of its metatable, which exists already
    Userdata(Userdata, *mut c_void),
    /// A LuaJIT view of a component, made by Lua when pushed
    #[cfg(any(feature = "luajit", feature = "luajit52"))]
    View(super::view::PreparedView),
}

/// Pushes a result, after every other Rust value of the call is gone. `[-0, +n, m]`, returns `n`, the number of results.
unsafe fn push_ready(l: *mut ffi::lua_State, ready: Ready) -> Result<c_int, &'static str> {
    unsafe {
        match ready {
            Ready::Nothing => Ok(0),
            Ready::Number(n) => {
                ffi::lua_pushnumber(l, n);
                Ok(1)
            }
            Ready::Integer(i) => {
                ffi::lua_pushinteger(l, i as ffi::lua_Integer);
                Ok(1)
            }
            Ready::Boolean(b) => {
                ffi::lua_pushboolean(l, b as c_int);
                Ok(1)
            }
            Ready::Value(value) => {
                if ffi::lua_checkstack(l, 1) == 0 {
                    return Err("stack overflow");
                }
                push_with_mlua(l, move |_, raw| {
                    if ffi::lua_checkstack(raw.state(), 1) == 0 {
                        return Err(mlua::Error::StackError);
                    }
                    // an existing value: pushing it doesn't allocate
                    value.push_into_stack(raw)?;
                    Ok(1)
                })
                .map_err(|_| "pushing the result failed")
            }
            Ready::Many(items) => {
                let n = items.len() as c_int;
                if ffi::lua_checkstack(l, n) == 0 {
                    return Err("stack overflow");
                }
                for item in items {
                    push_ready(l, item)?;
                }
                Ok(n)
            }
            #[cfg(any(feature = "luajit", feature = "luajit52"))]
            Ready::View(view) => {
                if ffi::lua_checkstack(l, 3) == 0 {
                    return Err("stack overflow");
                }
                super::view::push_view(l, &view);
                Ok(1)
            }
            Ready::Userdata(value, metatable) => {
                if ffi::lua_checkstack(l, 2) == 0 {
                    return Err("stack overflow");
                }
                // [.., mt] -> [.., v]
                raw_get_p(l, ffi::LUA_REGISTRYINDEX, metatable);
                super::reference::push_userdata(l, value);
                Ok(1)
            }
        }
    }
}

/// Pushes a new userdata for a function holder and returns its block. `[-0, +1, m]`. Luau drops it through its destructor,
/// other Lua versions through the `__gc` of its metatable.
unsafe fn new_holder_userdata(l: *mut ffi::lua_State, size: usize) -> *mut u8 {
    #[cfg(feature = "luau")]
    unsafe {
        ffi::lua_newuserdatadtor(l, size, luau_holder_dtor) as *mut u8
    }
    #[cfg(not(feature = "luau"))]
    unsafe {
        ffi::lua_newuserdata(l, size) as *mut u8
    }
}

#[cfg(feature = "luau")]
unsafe extern "C" fn luau_holder_dtor(_l: *mut ffi::lua_State, block: *mut c_void) {
    // Safety: only for holders, initialised right after they're made
    unsafe { drop_holder(align_up(block as *mut u8)) }
}

/// `__gc` of function holders: drops the function and marks the holder dead.
///
/// Called with the collected holder as the only argument: `[h]`.
#[cfg(not(feature = "luau"))]
unsafe extern "C-unwind" fn holder_gc(l: *mut ffi::lua_State) -> c_int {
    unsafe {
        // [h] -> [h, mt]
        if ffi::lua_type(l, 1) != ffi::LUA_TUSERDATA || ffi::lua_getmetatable(l, 1) == 0 {
            return 0;
        }
        // [h, mt, holder_mt]: only BMS' holders have the registry's holder metatable
        raw_get_p(l, ffi::LUA_REGISTRYINDEX, key(&HOLDER_METATABLE));
        let holder = ffi::lua_rawequal(l, -1, -2) != 0;
        // [h]
        ffi::lua_pop(l, 2);
        if holder {
            drop_holder(align_up(ffi::lua_touserdata(l, 1) as *mut u8));
        }
    }
    0
}

// ---------------------------------------------------------------- calls

const HOLDER_ALIVE: usize = 0;
const HOLDER_DEAD: usize = 1;

/// Function holders: a function and whether it was collected already.
#[repr(C)]
struct Holder {
    state: usize,
    function: ManuallyDrop<DynamicScriptFunction>,
}

/// The function of a holder, `None` once it was collected.
unsafe fn holder_function<'a>(block: *mut c_void) -> Option<&'a DynamicScriptFunction> {
    // Safety: holders are `Holder`s, initialised when they're made
    let holder = unsafe { &*(align_up(block as *mut u8) as *const Holder) };
    (holder.state == HOLDER_ALIVE).then(|| &*holder.function)
}

/// Drops the function of a holder, once.
unsafe fn drop_holder(base: *mut u8) {
    // Safety: holders are `Holder`s, initialised when they're made
    let holder = unsafe { &mut *(base as *mut Holder) };
    if holder.state == HOLDER_ALIVE {
        holder.state = HOLDER_DEAD;
        // Safety: alive until now, never used again
        let function = unsafe { ManuallyDrop::take(&mut holder.function) };
        let _ = catch_unwind(AssertUnwindSafe(|| drop(function)));
    }
}

/// Pushes a holder of a clone of the function. `[-0, +1, m]`: protected mode only.
///
/// Callers keep their Rust values outside of protected mode: a raise skips the destructors of this frame and its callers'.
unsafe fn push_holder(l: *mut ffi::lua_State, function: &DynamicScriptFunction) {
    unsafe {
        // [.., h]
        let block = new_holder_userdata(l, size_of::<Holder>() + ALIGN - 1);
        // cloned once the userdata exists, nothing to drop if making it raises
        (align_up(block) as *mut Holder).write(Holder {
            state: HOLDER_ALIVE,
            function: ManuallyDrop::new(function.clone()),
        });
        // [.., h, holder_mt | nil]
        if raw_get_p(l, ffi::LUA_REGISTRYINDEX, key(&HOLDER_METATABLE)) == ffi::LUA_TNIL {
            // first holder of this state: [.., h] -> [.., h, holder_mt]
            ffi::lua_pop(l, 1);
            ffi::lua_createtable(l, 0, 2);
            #[cfg(not(feature = "luau"))]
            {
                ffi::lua_pushcfunction(l, holder_gc);
                ffi::lua_setfield(l, -2, c"__gc".as_ptr());
            }
            ffi::lua_pushboolean(l, 0);
            ffi::lua_setfield(l, -2, c"__metatable".as_ptr());
            // [.., h, holder_mt, holder_mt] -> the copy goes to the registry -> [.., h, holder_mt]
            ffi::lua_pushvalue(l, -1);
            raw_set_p(l, ffi::LUA_REGISTRYINDEX, key(&HOLDER_METATABLE));
        }
        // pops holder_mt into h's metatable: [.., h]
        ffi::lua_setmetatable(l, -2);
    }
}

pub(crate) fn native_function(
    lua: &Lua,
    function: DynamicScriptFunction,
) -> mlua::Result<mlua::Function> {
    // Safety: protected mode, the stack guard of `exec_raw` keeps the stack balanced, `function` is dropped outside of it
    let entry = unsafe {
        lua.exec_raw((), |l| {
            // [h]
            push_holder(l, &function);
            // pops h into upvalue 1: [f]
            ffi::lua_pushcclosure(l, native_entry, 1);
        })
    }?;
    // on LuaJIT, a function with a C thunk is called through it, falling back to the entry
    #[cfg(any(feature = "luajit", feature = "luajit52"))]
    if let Some(c_function) =
        super::view::c_function(lua, &function, &entry).map_err(mlua::Error::external)?
    {
        return Ok(c_function);
    }
    Ok(entry)
}

/// Calls the function held by upvalue 1 with the whole stack as arguments: `[a1 (1), .., an (n = top)]`.
unsafe extern "C-unwind" fn native_entry(l: *mut ffi::lua_State) -> c_int {
    unsafe {
        let Some(function) = holder_function(ffi::lua_touserdata(l, ffi::lua_upvalueindex(1)))
        else {
            raise_str(l, c"the function was collected")
        };
        // the index of the top is the number of values
        let len = ffi::lua_gettop(l) as usize;
        call_holder(l, function, 1, len)
    }
}

/// Calls `function` with the `len` values from the absolute index `first` up as arguments, pushes its results and returns
/// how many, raises its errors. `[-0, +n, e]`, for C functions to return directly: Lua takes the top `n` values as results.
///
/// ```text
/// [.., a1 (first), .., alen]  ->  [.., a1, .., alen, r1 .. rn]
/// ```
unsafe fn call_holder(
    l: *mut ffi::lua_State,
    function: &DynamicScriptFunction,
    first: c_int,
    len: usize,
) -> c_int {
    // Safety: the arguments are on the stack
    unsafe { run(l, || call(l, function, first, len)) }
}

/// Runs `f`, then pushes its result or raises its error, once nothing of it is left to drop. `[-0, +n, e]`, returns `n`.
pub(crate) unsafe fn run(
    l: *mut ffi::lua_State,
    f: impl FnOnce() -> Result<Ready, InteropError>,
) -> c_int {
    let ready = match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(ready)) => ready,
        // Safety: the error is moved into the raised value
        Ok(Err(error)) => unsafe { raise(l, error) },
        // Safety: the payload is moved into the raised value
        Err(payload) => unsafe { resume_panic(l, payload) },
    };
    // Safety: only the result is left, it's plain values
    match unsafe { push_ready(l, ready) } {
        Ok(n) => n,
        // Safety: nothing left to drop
        Err(_) => unsafe { raise_str(l, c"failed to push the results of a native function") },
    }
}

/// Raises a panic the way mlua does for its callbacks: by panicking in one, so it's resumed once it reaches Rust (a
/// script's `pcall` catches it, as it does mlua's). `[-0, +1, e]`, never returns: `[..] -> [.., callback]`, called.
unsafe fn resume_panic(l: *mut ffi::lua_State, payload: Box<dyn std::any::Any + Send>) -> ! {
    unsafe {
        if ffi::lua_checkstack(l, 1) == 0 {
            // nothing may be left to drop when raising
            drop(payload);
            raise_str(l, c"a native function panicked")
        }
        let payload = std::cell::Cell::new(Some(payload));
        // the closure takes the payload, it's dropped by mlua either way
        let failed = push_with_mlua(l, move |lua, raw| {
            lua.create_function(move |_, ()| match payload.take() {
                Some(payload) => std::panic::resume_unwind(payload),
                None => Ok(()),
            })?
            .push_into_stack(raw)?;
            Ok(1)
        })
        .is_err();
        if !failed {
            // raises the panic, only plain values are alive in this frame
            ffi::lua_call(l, 0, 0);
        }
        raise_str(l, c"a native function panicked")
    }
}

/// Calls `function` with the `len` values from the absolute index `first` up as arguments (see [`LuaArgs`]).
///
/// `[-0, +0, -]`: returns the result to push. The arguments stay where they are.
unsafe fn call(
    l: *mut ffi::lua_State,
    function: &DynamicScriptFunction,
    first: c_int,
    len: usize,
) -> Result<Ready, InteropError> {
    // whether an argument goes the slow way (anything but numbers, booleans, nil and userdata, which are mostly references
    // and types): mlua is then locked once for the whole call instead of once per argument (the lock is reentrant,
    // callbacks into Lua lock it again)
    let needs_mlua = (0..len).any(|i| {
        // Safety: the index is on the stack
        !matches!(
            unsafe { ffi::lua_type(l, first + i as c_int) },
            ffi::LUA_TNUMBER | ffi::LUA_TBOOLEAN | ffi::LUA_TNIL | ffi::LUA_TUSERDATA
        )
    });
    let run = |lua: Option<&Lua>, raw: Option<&RawLua>| {
        let args = LuaArgs { l, first, len, raw };
        let mut ret = LuaReturn::new();
        {
            // mutable values given as copies are written back after the call, see `super::view::WriteBack`
            #[cfg(any(feature = "luajit", feature = "luajit52"))]
            let _write_back = super::view::WriteBack::begin();
            function.call_with(&args, &mut ret, LUA_CALLER_CONTEXT)?;
        }
        match lua {
            // Safety: `l` is the state of the call
            Some(lua) => unsafe { ret.prepare_with(l, lua) },
            // Safety: `l` is the state of the call
            None => unsafe { ret.prepare(l) },
        }
    };
    match needs_mlua {
        // Safety: `l` is the state of the call
        true => unsafe { with_raw(l, |lua, raw| run(Some(lua), Some(raw))) },
        false => run(None, None),
    }
}

/// Raises `error` as a Lua error. `[-0, +1, e]`, never returns: `[..] -> [.., error]`, raised.
unsafe fn raise(l: *mut ffi::lua_State, mut error: InteropError) -> ! {
    unsafe {
        let line = caller_line(l);
        let failed = push_with_mlua(l, move |lua, raw| {
            add_call_location(lua, &mut error, || line);
            error.to_lua_error().push_into_stack(raw)?;
            Ok(1)
        })
        .is_err();
        if failed {
            raise_str(l, c"failed to raise an error of a native function")
        }
        ffi::lua_error(l)
    }
}

/// Raises `message` as a Lua error. `[-0, +1, e]`, never returns: `[..] -> [.., message]`, raised.
pub(crate) unsafe fn raise_str(l: *mut ffi::lua_State, message: &'static std::ffi::CStr) -> ! {
    unsafe {
        ffi::lua_pushstring(l, message.as_ptr());
        ffi::lua_error(l)
    }
}

/// The line of the script calling the C function running on `l`, which may be a coroutine mlua isn't on.
unsafe fn caller_line(l: *mut ffi::lua_State) -> Option<u32> {
    unsafe {
        let mut ar: ffi::lua_Debug = std::mem::zeroed();
        #[cfg(feature = "luau")]
        let found = ffi::lua_getinfo(l, 1, c"l".as_ptr(), &mut ar) != 0;
        #[cfg(not(feature = "luau"))]
        let found = ffi::lua_getstack(l, 1, &mut ar) != 0
            && ffi::lua_getinfo(l, c"l".as_ptr(), &mut ar) != 0;
        found.then_some(ar.currentline.max(0) as u32)
    }
}

// ---------------------------------------------------------------- operators

/// The metamethod of an operator of references, see [`reference_operator`].
pub(crate) fn reference_operator_function(operator: ScriptOperatorNames) -> ffi::lua_CFunction {
    use ScriptOperatorNames::*;
    macro_rules! of {
        ($($op:ident),*) => {
            match operator {
                $($op => reference_operator::<{ $op as ffi::lua_Integer }>,)*
                // raises "unknown operator"
                _ => reference_operator::<-1>,
            }
        };
    }
    of!(
        Addition,
        Subtraction,
        Multiplication,
        Division,
        Remainder,
        Exponentiation,
        Equality,
        LessThanComparison,
        Negation,
        Length
    )
}

/// Operators of references, i.e. `t.translation + v` or `-t.translation`: the operator's function of the reference operand
/// (see [`dispatch::binary_function`]) is called with the operands as they are on the stack, the reference first.
///
/// Called with `[a (1), b (2)]` for binary operators, `[b, a]` when the reference is `b`; `[a (1), ..]` for unary ones.
/// Also called by [`comparison`] on its own stack.
unsafe extern "C-unwind" fn reference_operator<const OPERATOR: ffi::lua_Integer>(
    l: *mut ffi::lua_State,
) -> c_int {
    unsafe {
        let unary = matches!(
            operator_from_index(OPERATOR),
            Ok(ScriptOperatorNames::Negation | ScriptOperatorNames::Length)
        );
        // Lua passes the operand twice to unary metamethods: [a] for unary operators, [a, b] for binary ones
        let len = if unary { 1 } else { 2 };
        ffi::lua_settop(l, len);
        run(l, || {
            let operator = operator_from_index(OPERATOR)?;
            let world = ThreadWorldContainer::try_get_context()?.world;
            // the operands are borrowed from the stack, which keeps them: the metamethod's own frame (2 values) has room
            let reference = |idx| super::reference::reference_at(l, idx);
            let (function, on_left) = if unary {
                let receiver =
                    reference(1).ok_or_else(|| InteropError::str("expected a reference"))?;
                dispatch::unary_function(world, operator, receiver, LUA_CALLER_CONTEXT)
                    .map(|function| (function, true))?
            } else {
                let (receiver, on_left) = match reference(1) {
                    Some(receiver) => (receiver, true),
                    None => match reference(2) {
                        Some(receiver) => (receiver, false),
                        None => {
                            return Err(InteropError::str(
                                "neither operand of this operator is a value",
                            ));
                        }
                    },
                };
                dispatch::binary_function(world, operator, receiver, on_left, LUA_CALLER_CONTEXT)
                    .map(|function| (function, on_left))?
            };
            if !on_left {
                // the reference is the receiver, the first argument: [a, b] -> [b, a]
                ffi::lua_insert(l, 1);
            }
            call(l, &function, 1, len as usize)
        })
    }
}

/// Its addresses key the comparison functions in the registry, see [`push_comparison`].
static COMPARISON_KEYS: [u8; 3] = [0; 3];
/// `==`, see [`push_comparison`]
pub(crate) const EQ: usize = 0;
/// `<`
pub(crate) const LT: usize = 1;
/// `<=`
pub(crate) const LE: usize = 2;

/// Pushes the comparison `op` (`EQ`, `LT`, `LE`): one function per Lua state, the `__eq`, `__lt` and `__le` of references.
/// `[-0, +1, m]`: protected mode only.
pub(crate) unsafe fn push_comparison(l: *mut ffi::lua_State, op: usize) {
    unsafe {
        let key = key(&COMPARISON_KEYS[op.min(LE)]);
        // [.., f | nil]
        if raw_get_p(l, ffi::LUA_REGISTRYINDEX, key) == ffi::LUA_TFUNCTION {
            return;
        }
        // first use in this state: [..] -> [.., f, f] -> the copy goes to the registry -> [.., f]
        ffi::lua_pop(l, 1);
        let function: ffi::lua_CFunction = match op {
            EQ => comparison::<EQ>,
            LT => comparison::<LT>,
            _ => comparison::<LE>,
        };
        ffi::lua_pushcfunction(l, function);
        ffi::lua_pushvalue(l, -1);
        raw_set_p(l, ffi::LUA_REGISTRYINDEX, key);
    }
}

/// Compares as references. `a <= b` is `not (b < a)`.
///
/// Called with `[a (1), b (2)]`, returns the top: `[x, y, .., result]`.
unsafe extern "C-unwind" fn comparison<const OP: usize>(l: *mut ffi::lua_State) -> c_int {
    unsafe {
        // [a, b]; below, `x` and `y` are the operands as compared: `a`, `b`, swapped for `<=`
        ffi::lua_settop(l, 2);
        if OP == LE {
            // `b < a`: [a, b] -> [b, a]
            ffi::lua_insert(l, 1);
        }
        if OP == EQ {
            reference_operator::<{ ScriptOperatorNames::Equality as ffi::lua_Integer }>(l);
        } else {
            reference_operator::<{ ScriptOperatorNames::LessThanComparison as ffi::lua_Integer }>(
                l,
            );
        }
        if OP == LE {
            // [x, y, b < a, not (b < a)]
            let less = ffi::lua_toboolean(l, -1);
            ffi::lua_pushboolean(l, (less == 0) as c_int);
        }
        // the top is the result
        1
    }
}

/// Lua's operator metamethods and the operators they stand for.
const OPERATORS: [(&std::ffi::CStr, ScriptOperatorNames); 11] = [
    (c"__add", ScriptOperatorNames::Addition),
    (c"__sub", ScriptOperatorNames::Subtraction),
    (c"__mul", ScriptOperatorNames::Multiplication),
    (c"__div", ScriptOperatorNames::Division),
    (c"__mod", ScriptOperatorNames::Remainder),
    (c"__pow", ScriptOperatorNames::Exponentiation),
    (c"__eq", ScriptOperatorNames::Equality),
    (c"__lt", ScriptOperatorNames::LessThanComparison),
    (c"__unm", ScriptOperatorNames::Negation),
    (c"__len", ScriptOperatorNames::Length),
    (c"__tostring", ScriptOperatorNames::DisplayPrint),
];

fn operator_from_index(index: ffi::lua_Integer) -> Result<ScriptOperatorNames, InteropError> {
    OPERATORS
        .into_iter()
        .map(|(_, op)| op)
        .find(|op| *op as ffi::lua_Integer == index)
        .ok_or_else(|| InteropError::str("unknown operator"))
}

#[cfg(test)]
mod test {
    use bevy_ecs::world::World;
    use bevy_mod_scripting_bindings::{CurrentScriptAttachment, ScriptFunction, WorldExtensions};
    use bevy_mod_scripting_world::WorldAccessGuard;

    use super::*;

    /// A typed function's panic is resumed in Rust, a script's `pcall` catches it: like the panics of mlua's callbacks.
    #[test]
    fn panics_behave_like_mlua_callbacks() {
        let mut world = World::default();
        let cache = WorldAccessGuard::setup_cache(&world, CurrentScriptAttachment::empty());
        WorldAccessGuard::with_static_guard(&mut world, cache, |_| {
            let lua = Lua::new();
            crate::install(&lua).unwrap();
            let function =
                (|| -> bool { std::panic::panic_any("boom") }).into_dynamic_script_function();
            let function = native_function(&lua, function).unwrap();
            lua.globals().set("f", function).unwrap();
            let payload = catch_unwind(AssertUnwindSafe(|| lua.load("f()").exec()))
                .expect_err("the panic is resumed");
            assert_eq!(payload.downcast_ref::<&str>(), Some(&"boom"));
            let caught: bool = lua.load("return pcall(f)").eval().unwrap();
            assert!(!caught, "pcall catches it");
        });
    }

    #[derive(bevy_reflect::Reflect, Clone, Default)]
    struct P {
        x: f32,
    }

    /// Comparisons of references, and a typed function holding a borrowed argument calling back into Lua from a coroutine.
    #[test]
    fn comparisons_and_callbacks() {
        use bevy_mod_scripting_bindings::{
            FunctionCallContext, R, ReflectReference, function::namespace::NamespaceBuilder,
        };
        let mut world = World::default();
        world
            .get_resource_or_init::<bevy_ecs::reflect::AppTypeRegistry>()
            .write()
            .register::<P>();
        NamespaceBuilder::<P>::new(&mut world)
            .register("eq", |a: R<P>, b: R<P>| a.x == b.x)
            .register("lt", |a: R<P>, b: R<P>| a.x < b.x);
        let cache = WorldAccessGuard::setup_cache(&world, CurrentScriptAttachment::empty());
        WorldAccessGuard::with_static_guard(&mut world, cache, |_| {
            let lua = Lua::new();
            crate::install(&lua).unwrap();
            let globals = [
                (
                    "reference",
                    (|x: f32| ReflectReference::new_allocated(P { x }))
                        .into_dynamic_script_function(),
                ),
                (
                    "call_back",
                    (|ctx: FunctionCallContext,
                      v: R<P>,
                      f: DynamicScriptFunction|
                     -> Result<f32, InteropError> {
                        f.call([], ctx)?;
                        Ok(v.x)
                    })
                    .into_dynamic_script_function(),
                ),
            ];
            for (name, function) in globals {
                let function = native_function(&lua, function).unwrap();
                lua.globals().set(name, function).unwrap();
            }
            lua.load(
                r#"
                local a, b = reference(1), reference(2)
                assert(a == reference(1) and a ~= b and a < b and a <= reference(1) and not (b <= a), "references")
                local x = coroutine.wrap(function()
                    return call_back(a, function() return a.x + b.x end)
                end)()
                assert(x == 1, "a callback into Lua from a coroutine, the argument still borrowed")
                "#,
            )
            .exec()
            .unwrap();
            // closing a LuaJIT state holding mlua userdata (the reference) crashes in LuaJIT's GC in some build modes, a
            // known runtime issue unrelated to native values: https://github.com/mlua-rs/mlua/issues/757
            #[cfg(feature = "luajit")]
            std::mem::forget(lua);
        });
    }
}
