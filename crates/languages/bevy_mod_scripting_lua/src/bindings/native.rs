//! Calls from Lua into Rust, over the call protocol ([`Callable`]).
//!
//! Registered functions are raw C closures ([`native_function`]) lending their arguments straight off the stack
//! ([`LuaArgs`]): numbers, booleans and strings without mlua, anything else through it. Arguments stay on the stack for
//! the whole call, so the values borrowed from them can't be collected. Results are written by [`LuaReturn`].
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
    cell::OnceCell,
    ffi::c_void,
    mem::ManuallyDrop,
    os::raw::c_int,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};

use bevy_mod_scripting_bindings::{
    Arg, ArgTable, ArgVisitor, Args, Bound, Callable, InteropError, ListSink, MapSink,
    ReflectReference, Sink, TypeIndex, call_bound,
};
use bevy_mod_scripting_bindings_domain::ScriptOperatorNames;
use mlua::{FromLua, IntoLua, Lua, MultiValue, ffi, state::RawLua};

use super::{
    reference::{LuaReflectReference, schema_of, value_function, with_frame},
    script_value::{LuaSink, TableDepth, with_value},
};
use crate::{IntoInteropError, IntoMluaError, LuaContextAppData};

/// Its address keys the metatable of function holders in the registry
static HOLDER_METATABLE: u8 = 0;

fn key(p: &'static u8) -> *mut c_void {
    p as *const u8 as *mut c_void
}

/// Pushes `t[p]`, `t` being the table at `idx` (any index, pseudo-indices included), and returns its type.
/// `[-0, +1, -]`: raw gets don't raise.
///
/// ```text
/// [.., t, ..]  ->  [.., t, .., t[p]]
/// ```
unsafe fn raw_get_p(l: *mut ffi::lua_State, idx: c_int, p: *mut c_void) -> c_int {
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
unsafe fn raw_set_p(l: *mut ffi::lua_State, idx: c_int, p: *mut c_void) {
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
unsafe fn with_raw<R>(l: *mut ffi::lua_State, f: impl FnOnce(&Lua, &RawLua) -> R) -> R {
    // Safety: every state BMS calls into is made by mlua, which outlives the call
    let lua = unsafe { Lua::get_or_init_from_ptr(l) };
    lua.exec_raw_lua(|raw| f(lua, raw))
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
/// Argument `i` (0-based, as [`Args`] counts) is at absolute index `first + i`, see [`LuaArgs::idx`]. Nothing is pushed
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

impl Args for LuaArgs<'_> {
    fn len(&self) -> usize {
        self.len
    }

    fn with_arg(&self, i: usize, visit: &mut ArgVisitor<'_>) -> Result<(), InteropError> {
        if i >= self.len {
            return Err(InteropError::ArgumentCount {
                expected: i + 1,
                received: self.len,
            });
        }
        // Safety: the index is on the stack
        unsafe { with_stack_value(self.l, self.idx(i), self.raw, visit) }
    }
}

/// Lends the value at the absolute index `idx` of `l` to `visit`: scalars, strings and tables read in place (no
/// conversions, which raise), anything else through mlua. `[-0, +0, -]`, nothing which raises.
#[allow(
    clippy::unnecessary_cast,
    reason = "Lua's integer type differs between Lua versions"
)]
unsafe fn with_stack_value(
    l: *mut ffi::lua_State,
    idx: c_int,
    raw: Option<&RawLua>,
    visit: &mut ArgVisitor<'_>,
) -> Result<(), InteropError> {
    unsafe {
        match ffi::lua_type(l, idx) {
            ffi::LUA_TNIL | ffi::LUA_TNONE => visit(Arg::Unit),
            ffi::LUA_TBOOLEAN => visit(Arg::Bool(ffi::lua_toboolean(l, idx) != 0)),
            #[cfg(any(feature = "lua54", feature = "lua53", feature = "luau"))]
            ffi::LUA_TNUMBER if ffi::lua_isinteger(l, idx) != 0 => {
                visit(Arg::Integer(ffi::lua_tointeger(l, idx) as i64))
            }
            ffi::LUA_TNUMBER => visit(Arg::Float(ffi::lua_tonumber(l, idx))),
            ffi::LUA_TSTRING => {
                let mut len = 0;
                let data = ffi::lua_tolstring(l, idx, &mut len);
                let bytes = std::slice::from_raw_parts(data as *const u8, len);
                let string = std::str::from_utf8(bytes)
                    .map_err(|_| InteropError::str("a Lua string isn't valid UTF-8"))?;
                visit(Arg::Str(string))
            }
            ffi::LUA_TTABLE => {
                // released once the table, and what's nested in it, is read
                let _depth = TableDepth::enter()?;
                visit(Arg::Table(&StackTable {
                    l,
                    idx,
                    raw,
                    table: OnceCell::new(),
                }))
            }
            _ => {
                let value = |raw: &RawLua| {
                    at_index::<mlua::Value>(raw, l, idx).map_err(IntoInteropError::to_bms_error)
                };
                let value = match raw {
                    Some(raw) => value(raw),
                    None => with_raw(l, |_, raw| value(raw)),
                }?;
                with_value(&value, visit)
            }
        }
    }
}

/// A table argument read in place on the stack, at the absolute index `idx`, with raw accesses (no metamethods).
/// Elements are pushed above everything else for the visit and popped after it.
struct StackTable<'a> {
    l: *mut ffi::lua_State,
    idx: c_int,
    raw: Option<&'a RawLua>,
    /// the table as mlua's, made on the first string key (see [`ArgTable::with_key`])
    table: OnceCell<mlua::Table>,
}

impl StackTable<'_> {
    /// Visits the value on the top unless it's nil, then pops it: `[.., v] -> [..]`.
    unsafe fn visit_top(&self, visit: &mut ArgVisitor<'_>) -> Result<bool, InteropError> {
        unsafe {
            let top = ffi::lua_gettop(self.l);
            let result = match ffi::lua_type(self.l, top) {
                ffi::LUA_TNIL => Ok(false),
                _ => with_stack_value(self.l, top, self.raw, visit).map(|()| true),
            };
            ffi::lua_pop(self.l, 1);
            result
        }
    }
}

impl ArgTable for StackTable<'_> {
    fn len(&self) -> usize {
        // Safety: a table, the raw length doesn't raise
        unsafe { ffi::lua_rawlen(self.l, self.idx) }
    }

    fn with_index(&self, index: usize, visit: &mut ArgVisitor<'_>) -> Result<bool, InteropError> {
        // Safety: raw gets don't raise; the element is popped by `visit_top`
        unsafe {
            if ffi::lua_checkstack(self.l, 1) == 0 {
                return Err(InteropError::str("stack overflow"));
            }
            ffi::lua_rawgeti(self.l, self.idx, index as ffi::lua_Integer + 1);
            self.visit_top(visit)
        }
    }

    fn with_key(&self, key: Arg<'_>, visit: &mut ArgVisitor<'_>) -> Result<bool, InteropError> {
        // Safety: pushing scalars and raw gets don't raise; the element is popped by `visit_top`
        unsafe {
            if ffi::lua_checkstack(self.l, 2) == 0 {
                return Err(InteropError::str("stack overflow"));
            }
            match key {
                Arg::Integer(key) => ffi::lua_pushinteger(self.l, key as ffi::lua_Integer),
                Arg::Float(key) => ffi::lua_pushnumber(self.l, key),
                Arg::Bool(key) => ffi::lua_pushboolean(self.l, key as c_int),
                // pushing a string allocates, which raises: through mlua, in protected mode
                Arg::Str(key) => {
                    let value = |raw: &RawLua| {
                        let table = match self.table.get() {
                            Some(table) => table,
                            None => {
                                let table = at_index::<mlua::Table>(raw, self.l, self.idx)
                                    .map_err(IntoInteropError::to_bms_error)?;
                                self.table.get_or_init(|| table)
                            }
                        };
                        table
                            .raw_get::<mlua::Value>(key)
                            .map_err(IntoInteropError::to_bms_error)
                    };
                    let value = match self.raw {
                        Some(raw) => value(raw),
                        None => with_raw(self.l, |_, raw| value(raw)),
                    }?;
                    return match value {
                        mlua::Value::Nil => Ok(false),
                        value => with_value(&value, visit).map(|()| true),
                    };
                }
                _ => return Ok(false),
            }
            ffi::lua_rawget(self.l, self.idx);
            self.visit_top(visit)
        }
    }

    fn for_each(
        &self,
        visit: &mut dyn FnMut(Arg<'_>, Arg<'_>) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        // Safety: `lua_next` only raises on keys not in the table, the visits don't change it; keys are only read in
        // place (never converted, which would confuse `lua_next`)
        unsafe {
            if ffi::lua_checkstack(self.l, 3) == 0 {
                return Err(InteropError::str("stack overflow"));
            }
            // [.., nil] -> lua_next -> [.., key, value]
            ffi::lua_pushnil(self.l);
            while ffi::lua_next(self.l, self.idx) != 0 {
                let top = ffi::lua_gettop(self.l);
                let result = with_stack_value(self.l, top - 1, self.raw, &mut |key| {
                    with_stack_value(self.l, top, self.raw, &mut |value| visit(key, value))
                });
                if let Err(error) = result {
                    ffi::lua_pop(self.l, 2);
                    return Err(error);
                }
                // keeps the key for the next step: [.., key, value] -> [.., key]
                ffi::lua_pop(self.l, 1);
            }
            Ok(())
        }
    }
}

// ---------------------------------------------------------------- results

enum Pending {
    Nothing,
    Number(f64),
    Integer(i64),
    Boolean(bool),
    Value(mlua::Value),
    Values(MultiValue),
}

/// The result of a call, kept until the call is over: scalars as they are, anything else made a Lua value right away
/// (by mlua, which raises nothing). See [`LuaReturn::finish`].
pub(crate) struct LuaReturn<'lua> {
    lua: &'lua Lua,
    pending: Pending,
    error: Option<InteropError>,
}

impl<'lua> LuaReturn<'lua> {
    fn new(lua: &'lua Lua) -> Self {
        Self {
            lua,
            pending: Pending::Nothing,
            error: None,
        }
    }

    /// The result, ready to be pushed once every other Rust value of the call is gone.
    fn finish(self) -> Result<Ready, InteropError> {
        if let Some(error) = self.error {
            return Err(error);
        }
        Ok(match self.pending {
            Pending::Nothing => Ready::Nothing,
            Pending::Number(n) => Ready::Number(n),
            Pending::Integer(i) => Ready::Integer(i),
            Pending::Boolean(b) => Ready::Boolean(b),
            Pending::Value(value) => Ready::Value(value),
            Pending::Values(values) => Ready::Values(values),
        })
    }

    /// Writes the result through a [`LuaSink`] of results.
    fn values(
        &mut self,
        write: impl FnOnce(&mut LuaSink<'lua>) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        let mut sink = LuaSink::results(self.lua);
        write(&mut sink)?;
        // one value without a `MultiValue`, which allocates
        self.pending = match sink.is_single() {
            true => Pending::Value(sink.into_value()?),
            false => Pending::Values(sink.into_values()?),
        };
        Ok(())
    }

    /// [`Self::values`] of writes which can't fail in the protocol: the error is returned by [`Self::finish`].
    fn value(&mut self, write: impl FnOnce(&mut LuaSink<'lua>)) {
        if let Err(error) = self.values(|sink| {
            write(sink);
            Ok(())
        }) {
            self.error.get_or_insert(error);
        }
    }
}

impl Sink for LuaReturn<'_> {
    fn unit(&mut self) {
        self.pending = Pending::Nothing;
    }

    fn bool(&mut self, value: bool) {
        self.pending = Pending::Boolean(value);
    }

    fn integer(&mut self, value: i64) {
        self.pending = Pending::Integer(value);
    }

    fn float(&mut self, value: f64) {
        self.pending = Pending::Number(value);
    }

    fn str(&mut self, value: &str) {
        self.value(|sink| sink.str(value));
    }

    fn reference(&mut self, reference: ReflectReference) {
        self.value(|sink| sink.reference(reference));
    }

    fn type_index(&mut self, type_index: TypeIndex) {
        self.value(|sink| sink.type_index(type_index));
    }

    fn variant(&mut self, type_index: TypeIndex, variant_index: u32) {
        self.value(|sink| sink.variant(type_index, variant_index));
    }

    fn function(&mut self, function: Arc<dyn Callable>) {
        self.value(|sink| sink.function(function));
    }

    fn list(
        &mut self,
        size_hint: usize,
        fill: &mut dyn FnMut(&mut dyn ListSink) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        self.values(|sink| sink.list(size_hint, fill))
    }

    fn map(
        &mut self,
        size_hint: usize,
        fill: &mut dyn FnMut(&mut dyn MapSink) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        self.values(|sink| sink.map(size_hint, fill))
    }

    fn multiple(
        &mut self,
        size_hint: usize,
        fill: &mut dyn FnMut(&mut dyn ListSink) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        self.values(|sink| sink.multiple(size_hint, fill))
    }
}

/// A result ready to be pushed, see [`push_ready`].
enum Ready {
    Nothing,
    Number(f64),
    Integer(i64),
    Boolean(bool),
    Value(mlua::Value),
    Values(MultiValue),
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
            Ready::Values(values) => {
                let n = values.len() as c_int;
                if ffi::lua_checkstack(l, n) == 0 {
                    return Err("stack overflow");
                }
                push_with_mlua(l, move |_, raw| {
                    if ffi::lua_checkstack(raw.state(), n) == 0 {
                        return Err(mlua::Error::StackError);
                    }
                    // existing values: pushing them doesn't allocate
                    for value in values {
                        value.push_into_stack(raw)?;
                    }
                    Ok(n)
                })
                .map_err(|_| "pushing the results failed")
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

/// A function and what it's bound to (passed as its first argument), see [`call_bound`].
type HeldFunction = (Arc<dyn Callable>, Option<Bound>);

/// Function holders: a function and whether it was collected already.
#[repr(C)]
struct Holder {
    state: usize,
    function: ManuallyDrop<HeldFunction>,
}

/// The function of a holder, `None` once it was collected.
unsafe fn holder_function<'a>(block: *mut c_void) -> Option<&'a HeldFunction> {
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
unsafe fn push_holder(l: *mut ffi::lua_State, function: &HeldFunction) {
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

/// A Lua function calling `function` (with `bound` first, if given), see the [module docs](self): a C closure of
/// [`native_entry`] whose upvalue 1 is the holder of `function`.
pub(crate) fn native_function(
    lua: &Lua,
    function: Arc<dyn Callable>,
    bound: Option<Bound>,
) -> mlua::Result<mlua::Function> {
    let function: HeldFunction = (function, bound);
    // Safety: protected mode, the stack guard of `exec_raw` keeps the stack balanced, `function` is dropped outside of it
    unsafe {
        lua.exec_raw((), |l| {
            // [h]
            push_holder(l, &function);
            // pops h into upvalue 1: [f]
            ffi::lua_pushcclosure(l, native_entry, 1);
        })
    }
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
        let (function, bound) = function;
        run(l, || call(l, &**function, *bound, 1, len))
    }
}

/// Runs `f`, then pushes its result or raises its error, once nothing of it is left to drop. `[-0, +n, e]`, returns `n`,
/// for C functions to return directly: Lua takes the top `n` values as results.
unsafe fn run(l: *mut ffi::lua_State, f: impl FnOnce() -> Result<Ready, InteropError>) -> c_int {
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

/// Calls `function` (with `bound` first, if given) with the `len` values from the absolute index `first` up as
/// arguments (see [`LuaArgs`]), in a frame of the running script's world.
///
/// `[-0, +0, -]`: returns the result to push. The arguments stay where they are.
unsafe fn call(
    l: *mut ffi::lua_State,
    function: &dyn Callable,
    bound: Option<Bound>,
    first: c_int,
    len: usize,
) -> Result<Ready, InteropError> {
    // whether an argument goes the slow way (anything but numbers, booleans, strings and nil): mlua is then locked once
    // for the whole call instead of once per argument (the lock is reentrant, callbacks into Lua lock it again)
    let needs_mlua = (0..len).any(|i| {
        // Safety: the index is on the stack
        !matches!(
            unsafe { ffi::lua_type(l, first + i as c_int) },
            ffi::LUA_TNUMBER | ffi::LUA_TBOOLEAN | ffi::LUA_TNIL | ffi::LUA_TSTRING
        )
    });
    // Safety: every state BMS calls into is made by mlua, which outlives the call
    let lua = unsafe { Lua::get_or_init_from_ptr(l) };
    let run = |raw: Option<&RawLua>| {
        with_frame(|frame, _| {
            let mut args = LuaArgs { l, first, len, raw };
            // `SimpleEnum.Struct:new{..}` passes the variant the function is bound to again, as `self`
            if let Some(bound) = bound
                && len > 0
                && is_bound_itself(&args, bound)?
            {
                args.first += 1;
                args.len -= 1;
            }
            let mut ret = LuaReturn::new(lua);
            match bound {
                Some(bound) => call_bound(function, frame, bound, &args, &mut ret)?,
                None => function.call(frame, &args, &mut ret)?,
            }
            ret.finish()
        })
    };
    match needs_mlua {
        // Safety: `l` is the state of the call
        true => unsafe { with_raw(l, |_, raw| run(Some(raw))) },
        false => run(None),
    }
}

/// Whether the first argument is the type or variant `bound` itself, as a call with `:` passes it.
fn is_bound_itself(args: &LuaArgs<'_>, bound: Bound) -> Result<bool, InteropError> {
    let mut is_bound = false;
    args.with_arg(0, &mut |arg| {
        is_bound = match (arg, bound) {
            (Arg::Type(type_index), Bound::Type(bound)) => type_index == bound,
            (Arg::Variant(type_index, variant_index), Bound::Variant(bound)) => {
                type_index == bound.type_index && variant_index == bound.variant_index
            }
            _ => false,
        };
        Ok(())
    })?;
    Ok(is_bound)
}

/// Raises `error` as a Lua error, with where in the script the call failed. `[-0, +1, e]`, never returns:
/// `[..] -> [.., error]`, raised.
unsafe fn raise(l: *mut ffi::lua_State, error: InteropError) -> ! {
    unsafe {
        let line = caller_line(l);
        let failed = push_with_mlua(l, move |lua, raw| {
            let error = match line {
                Some(line) => {
                    let script = lua.app_data_ref::<LuaContextAppData>().and_then(|data| {
                        data.last_loaded_script_name
                            .as_ref()
                            .map(|name| name.to_string())
                    });
                    error.with_context(match script {
                        Some(script) => {
                            format!("in language: Lua, in script: {script}, at line: {line}")
                        }
                        None => format!("in language: Lua, at line: {line}"),
                    })
                }
                None => error,
            };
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
unsafe fn raise_str(l: *mut ffi::lua_State, message: &'static std::ffi::CStr) -> ! {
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

/// Operators of references, i.e. `t.translation + v` or `-t.translation`: the operator's function of the reference
/// operand's type (`add`, or the reflected `rsub` for `2 - v`, see [`ScriptOperatorNames`]) is called with the operands
/// as they are on the stack, the reference first.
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
            let (function, on_left) = with_raw(l, |_, raw| {
                let reference = |idx| {
                    at_index::<mlua::UserDataRef<LuaReflectReference>>(raw, l, idx)
                        .ok()
                        .map(|reference| reference.0.place().end_type())
                };
                let (receiver, on_left) = match (reference(1), unary) {
                    (Some(receiver), _) => (receiver, true),
                    (None, true) => return Err(InteropError::str("expected a reference")),
                    (None, false) => match reference(2) {
                        Some(receiver) => (receiver, false),
                        None => {
                            return Err(InteropError::str(
                                "neither operand of this operator is a value",
                            ));
                        }
                    },
                };
                let name = match on_left {
                    true => operator.script_function_name(),
                    false => operator
                        .reflected_script_function_name()
                        .ok_or(InteropError::str(
                            "the right operand of this operator can't be a value",
                        ))?,
                };
                with_frame(|_, script_schema| {
                    value_function(schema_of(script_schema)?, receiver, name)
                })
                .map(|function| (function, on_left))
            })?;
            if !on_left {
                // the reference is the receiver, the first argument: [a, b] -> [b, a]
                ffi::lua_insert(l, 1);
            }
            call(l, &*function, None, 1, len as usize)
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
    use bevy_mod_scripting_bindings::{CurrentScriptAttachment, WorldExtensions};
    use bevy_mod_scripting_world::WorldAccessGuard;

    use super::*;

    /// A function's panic is resumed in Rust, a script's `pcall` catches it: like the panics of mlua's callbacks.
    #[test]
    fn panics_behave_like_mlua_callbacks() {
        use bevy_mod_scripting_bindings::IntoCallable;
        let lua = Lua::new();
        let function = (|| -> bool { std::panic::panic_any("boom") }).into_callable();
        function
            .resolve(&bevy_mod_scripting_bindings::Schema::default())
            .unwrap();
        let function = native_function(&lua, function, None).unwrap();
        lua.globals().set("f", function).unwrap();
        let payload = catch_unwind(AssertUnwindSafe(|| lua.load("f()").exec()))
            .expect_err("the panic is resumed");
        assert_eq!(payload.downcast_ref::<&str>(), Some(&"boom"));
        let caught: bool = lua.load("return pcall(f)").eval().unwrap();
        assert!(!caught, "pcall catches it");
    }

    #[derive(bevy_reflect::Reflect, Clone, Default)]
    struct P {
        x: f32,
    }

    /// Comparisons of references, and a function holding a borrowed argument calling back into Lua from a coroutine.
    #[test]
    fn comparisons_and_callbacks() {
        use bevy_mod_scripting_bindings::{
            FunctionCallContext, FunctionScope, R, ScriptSchema, ScriptValue,
            function::namespace::NamespaceBuilder,
        };
        let mut world = World::default();
        NamespaceBuilder::<P>::new(&mut world)
            .register("eq", |a: R<P>, b: R<P>| a.x == b.x)
            .register("lt", |a: R<P>, b: R<P>| a.x < b.x);
        NamespaceBuilder::<()>::in_namespace(&mut world, "test")
            .register("reference", |ctxt: FunctionCallContext, x: f32| {
                ctxt.allocate(Box::new(P { x }))
            })
            .register(
                "call_back",
                |ctxt: FunctionCallContext,
                 v: R<P>,
                 f: Arc<dyn Callable>|
                 -> Result<f32, InteropError> {
                    let no_args: &[Arg] = &[];
                    f.call(ctxt.frame(), &no_args, &mut ScriptValue::Unit)?;
                    Ok(v.x)
                },
            );
        assert_eq!(ScriptSchema::freeze(&mut world), Vec::<String>::new());
        let cache = WorldAccessGuard::setup_cache(&world, CurrentScriptAttachment::empty());
        WorldAccessGuard::with_static_guard(&mut world, cache, |world| {
            let lua = Lua::new();
            lua.set_app_data(super::super::script_value::LuaFunctionCache::default());
            let script_schema = world.script_schema().unwrap();
            let functions = &script_schema.functions;
            for (name, id) in functions.in_scope(&FunctionScope::Namespace("test".into())) {
                let function =
                    super::super::script_value::member_function(&lua, functions, id, None).unwrap();
                lua.globals().set(name.to_string(), function).unwrap();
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
