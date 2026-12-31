//! Values crossing between Rust and the stack, over the call protocol.
//!
//! Rust can write to a stack while it reads from it: `Arg::write` copies a table by visiting each element, and pushing what it
//! becomes. So what a read keeps on the stack while visiting is removed from where it is, not popped: there can be results above.

use std::{
    ffi::{CStr, c_int},
    slice, str,
    sync::Arc,
};

use bevy_mod_scripting_bindings::{
    Arg, ArgTable, ArgVisitor, Args, Bound, Callable, EnumVariantRef, Frame, FromArg, InteropError,
    IntoSink, ListSink, MapSink, ReflectReference, ScriptTypeDescriptor, Sink, SinkFill, TypeIndex,
};
use mlua_sys::*;

use super::{
    call::lua_pop_error,
    errors::{error_text, lua_to_error},
    functions::{StackFunction, lua_push_callable},
    references::{lua_push_reference, lua_to_reference},
    table::{StackTable, TableFill, lua_reserve},
    types::{lua_push_type, lua_to_type},
};

/// `[-0, +0, -]` Lends the value at `index` to `visit`. Strings are borrowed from Lua, which keeps them as long as they are on
/// the stack.
///
/// # Safety
/// See [`stack`](super). There is a value at `index`, and `visit` leaves it there. No script is running (see
/// `VmData::in_script`).
pub(crate) unsafe fn lua_with_value(
    state: *mut lua_State,
    index: c_int,
    visit: &mut ArgVisitor<'_>,
) -> Result<(), InteropError> {
    // SAFETY: promised by the caller
    unsafe { lua_with_nested_value(state, index, 0, visit) }
}

/// `[-0, +0, -]` [`lua_with_value`], for a value inside of `depth` tables.
///
/// # Safety
/// As [`lua_with_value`].
pub(super) unsafe fn lua_with_nested_value(
    state: *mut lua_State,
    index: c_int,
    depth: usize,
    visit: &mut ArgVisitor<'_>,
) -> Result<(), InteropError> {
    // SAFETY: promised by the caller
    unsafe {
        match lua_type(state, index) {
            LUA_TNIL => visit(Arg::Unit),
            LUA_TBOOLEAN => visit(Arg::Bool(lua_toboolean(state, index) != 0)),
            // Lua versions without integers count floats without a fraction
            LUA_TNUMBER if lua_isinteger(state, index) != 0 => {
                visit(Arg::Integer(lua_tointeger(state, index)))
            }
            LUA_TNUMBER => visit(Arg::Float(lua_tonumber(state, index))),
            LUA_TSTRING => {
                let mut len = 0;
                // doesn't change the value or raise an error, as it is a string already
                let text = lua_tolstring(state, index, &mut len);
                match str::from_utf8(slice::from_raw_parts(text.cast(), len)) {
                    Ok(text) => visit(Arg::Str(text)),
                    Err(_) => Err(InteropError::str("a Lua string isn't valid UTF-8")),
                }
            }
            LUA_TTABLE => visit(Arg::Table(&StackTable::new(state, index, depth)?)),
            LUA_TFUNCTION => visit(Arg::Function(&StackFunction::new(state, index))),
            other => {
                if let Some(reference) = lua_to_reference(state, index)? {
                    return visit(Arg::reference(&*reference));
                }
                if let Some(value) = lua_to_type(state, index)? {
                    return visit(value.arg());
                }
                if let Some(error) = lua_to_error(state, index) {
                    return visit(Arg::Str(&error_text(&error)));
                }
                let kind = CStr::from_ptr(lua_typename(state, other)).to_string_lossy();
                Err(InteropError::string(format!(
                    "a Lua {kind} can't be passed to Rust yet"
                )))
            }
        }
    }
}

/// `[-1, +0, -]` Pops a value, and writes it into `sink`.
///
/// ```text
/// Stack: .. value  ->  ..
/// ```
///
/// # Safety
/// See [`stack`](super). There is a value on top, and `sink` doesn't use this stack.
pub(crate) unsafe fn lua_pop_value(
    state: *mut lua_State,
    sink: &mut dyn Sink,
) -> Result<(), InteropError> {
    // SAFETY: promised by the caller
    unsafe {
        let written = lua_with_value(state, -1, &mut |arg| arg.write(sink));
        lua_pop(state, 1);
        written
    }
}

/// A single value Rust passes to Lua, [`lua_push`] is how Lua represents each. Tables aren't one, they are filled in place by
/// [`StackSink`]. The other way around, values are [`Arg`]s, see [`lua_with_value`].
pub(crate) enum LuaValue<'a> {
    Nil,
    Boolean(bool),
    Integer(i64),
    Number(f64),
    /// Copied by Lua
    String(&'a str),
    /// Rust functions are owned by Lua from then on, Lua's are pushed as themselves, see [`lua_push_callable`]
    Function(Arc<dyn Callable>),
    /// A type or a variant, see [`lua_push_type`]
    Type(Bound),
    /// Owned by Lua from then on, see [`lua_push_reference`]
    Reference(ReflectReference),
}

/// `[-0, +1, -]` Pushes `value`, or nothing if that fails.
///
/// ```text
/// Stack: ..  ->  .. value
/// ```
///
/// # Safety
/// See [`stack`](super). No script is running (see `VmData::in_script`).
#[inline] // without it every push goes through the match
pub(crate) unsafe fn lua_push(
    state: *mut lua_State,
    value: LuaValue<'_>,
) -> Result<(), InteropError> {
    // SAFETY: promised by the caller
    unsafe {
        match value {
            LuaValue::Nil => lua_pushnil(state),
            LuaValue::Boolean(value) => lua_pushboolean(state, value.into()),
            #[cfg(any(feature = "lua53", feature = "lua54"))]
            LuaValue::Integer(value) => lua_pushinteger(state, value),
            #[cfg(not(any(feature = "lua53", feature = "lua54")))]
            LuaValue::Integer(value) => lua_pushnumber(state, value as lua_Number),
            LuaValue::Number(value) => lua_pushnumber(state, value),
            LuaValue::String(value) => {
                lua_pushlstring(state, value.as_ptr().cast(), value.len());
            }
            LuaValue::Function(function) => lua_push_callable(state, function)?,
            LuaValue::Type(value) => lua_push_type(state, value)?,
            LuaValue::Reference(reference) => lua_push_reference(state, reference)?,
        }
    }
    Ok(())
}

/// `[-0, +1, -]` Pushes `value`. If it can't be passed to Lua, there may be nothing or part of it on the stack.
///
/// ```text
/// Stack: ..  ->  .. value
/// ```
///
/// # Safety
/// See [`stack`](super), but there may be no free slots. No script is running (see `VmData::in_script`).
pub(crate) unsafe fn lua_push_arg(
    state: *mut lua_State,
    value: Arg<'_>,
) -> Result<(), InteropError> {
    // SAFETY: promised by the caller
    unsafe { lua_push_results(state, |sink| value.write(sink)) }.map(|_| ())
}

/// `[-0, +?, -]` Pushes what `write` writes, and returns how many values that is: several for a tuple. If it fails, some may be left on
/// the stack.
///
/// ```text
/// Stack: ..  ->  .. results..
/// ```
///
/// # Safety
/// See [`stack`](super), but there may be no free slots. No script is running (see `VmData::in_script`).
pub(crate) unsafe fn lua_push_results(
    state: *mut lua_State,
    write: impl FnOnce(&mut dyn Sink) -> Result<(), InteropError>,
) -> Result<c_int, InteropError> {
    // SAFETY: promised by the caller
    let mut sink = unsafe {
        lua_reserve(state, 1)?;
        StackSink::new(state)
    };
    write(&mut sink)?;
    sink.finish()
}

/// `[-0, +?, -]` Pushes `args` as the arguments of a call, and returns how many: several for a tuple, none for `()`.
///
/// ```text
/// Stack: ..  ->  .. args..
/// ```
///
/// # Safety
/// As [`lua_push_results`].
pub(crate) unsafe fn lua_push_args<A: IntoSink>(
    state: *mut lua_State,
    frame: &Frame<'_>,
    args: A,
) -> Result<c_int, InteropError> {
    match A::script_type() {
        // it would be nil
        ScriptTypeDescriptor::Unit => Ok(0),
        // SAFETY: promised by the caller
        _ => unsafe { lua_push_results(state, |sink| args.write(sink, frame)) },
    }
}

/// `[-0, +1, -]` Pushes the one value `write` writes: a list for a tuple, nil if it writes none. If it fails, part of it may be left on
/// the stack.
///
/// ```text
/// Stack: ..  ->  .. value
/// ```
///
/// # Safety
/// As [`lua_push_results`].
pub(crate) unsafe fn lua_push_one(
    state: *mut lua_State,
    write: impl FnOnce(&mut dyn Sink) -> Result<(), InteropError>,
) -> Result<(), InteropError> {
    // SAFETY: promised by the caller
    unsafe {
        lua_reserve(state, 1)?;
        let top = lua_gettop(state);
        let mut sink = StackSink {
            in_tuple: true,
            ..StackSink::new(state)
        };
        write(&mut sink)?;
        sink.finish()?;
        lua_settop(state, top + 1); // value
    }
    Ok(())
}

/// `[-1, +0, -]` Pops the result of a call and reads it as a `T`, or its error if `status` isn't `LUA_OK`.
///
/// ```text
/// Stack: .. result  ->  ..
/// ```
///
/// # Safety
/// See [`stack`](super). There is a value on top, and no script is running (see `VmData::in_script`).
pub(crate) unsafe fn lua_read_result<T: FromArg>(
    state: *mut lua_State,
    status: c_int,
    frame: &Frame<'_>,
) -> Result<T, InteropError> {
    // SAFETY: promised by the caller
    unsafe {
        if status != LUA_OK {
            return Err(lua_pop_error(state)); //
        }
        let mut result = None;
        let read = lua_with_value(state, -1, &mut |arg| {
            result = Some(T::read(arg, frame)?);
            Ok(())
        });
        lua_pop(state, 1); //
        read?;
        result.ok_or(InteropError::str("the result wasn't read"))
    }
}

/// The arguments of the running function: the first `len` values of its stack.
pub(crate) struct StackArgs {
    state: *mut lua_State,
    len: c_int,
}

impl StackArgs {
    /// `[-0, +0, -]` Everything on the stack.
    ///
    /// # Safety
    /// See [`stack`](super). What is on the stack now stays there while the arguments are used.
    pub(crate) unsafe fn new(state: *mut lua_State) -> Self {
        // SAFETY: promised by the caller
        let len = unsafe { lua_gettop(state) };
        Self { state, len }
    }
}

impl Args for StackArgs {
    fn len(&self) -> usize {
        self.len as usize
    }

    fn with_arg(&self, index: usize, visit: &mut ArgVisitor<'_>) -> Result<(), InteropError> {
        if index >= self.len() {
            return Err(InteropError::ArgumentCount {
                expected: index + 1,
                received: self.len(),
            });
        }
        // SAFETY: promised in `new`, Lua counts from 1
        unsafe { lua_with_value(self.state, index as c_int + 1, visit) }
    }
}

/// Pushes the results of the running function: one value, or several for a tuple.
pub(crate) struct StackSink {
    state: *mut lua_State,
    /// How many values were on the stack before the results
    below: c_int,
    /// Whether the slot reserved for the next value is still free
    has_slot: bool,
    /// In a tuple or table, a tuple inside of it is a list
    in_tuple: bool,
    /// The first value which couldn't be pushed
    error: Option<InteropError>,
}

impl StackSink {
    /// `[-0, +0, -]` Pushes results on top of what is on the stack now.
    ///
    /// # Safety
    /// See [`stack`](super). No script is running (see `VmData::in_script`), so that pushing can't raise an error. What is on
    /// the stack now stays there while the sink is used.
    pub(crate) unsafe fn new(state: *mut lua_State) -> Self {
        Self {
            state,
            // SAFETY: promised by the caller
            below: unsafe { lua_gettop(state) },
            has_slot: true,
            in_tuple: false,
            error: None,
        }
    }

    /// `[-0, +0, -]` How many results were pushed.
    pub(crate) fn finish(self) -> Result<c_int, InteropError> {
        match self.error {
            Some(error) => Err(error),
            // SAFETY: promised in `new`
            None => Ok(unsafe { lua_gettop(self.state) } - self.below),
        }
    }

    /// `[-0, +0, -]` Makes sure there is room for one more value: the reserved slot, or a new one if more values are written than
    /// asked for.
    #[inline]
    fn take_slot(&mut self) -> Result<(), InteropError> {
        if std::mem::take(&mut self.has_slot) {
            return Ok(());
        }
        // SAFETY: promised in `new`
        unsafe { lua_reserve(self.state, 1) }
    }

    /// `[-0, +1, -]` Pushes `value`, or keeps the error.
    ///
    /// ```text
    /// Stack: ..  ->  .. value
    /// ```
    #[inline]
    fn push_value(&mut self, value: LuaValue<'_>) {
        let pushed = self
            .take_slot()
            // SAFETY: promised in `new`
            .and_then(|()| unsafe { lua_push(self.state, value) });
        if let Err(error) = pushed {
            self.error.get_or_insert(error);
        }
    }

    /// `[-0, +1, -]` Pushes the one value `fill` writes, nil if it writes none.
    ///
    /// ```text
    /// Stack: ..  ->  .. value
    /// ```
    pub(super) fn push_one(&mut self, fill: &mut SinkFill<'_>) -> Result<(), InteropError> {
        // SAFETY: promised in `new`
        unsafe {
            lua_reserve(self.state, 1)?;
            self.has_slot = true;
            let top = lua_gettop(self.state);
            fill(self)?;
            self.has_slot = false;
            if let Some(error) = self.error.take() {
                return Err(error);
            }
            lua_settop(self.state, top + 1); // value
        }
        Ok(())
    }

    /// `[-0, +1, -]` Pushes a table, and lets `fill` fill it. A tuple inside of it is a list.
    ///
    /// ```text
    /// Stack: ..  ->  .. table
    /// ```
    fn push_table(
        &mut self,
        list_len: usize,
        map_len: usize,
        fill: impl FnOnce(&mut TableFill<'_>) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        // only hints: Lua raises an error for sizes it can't have, and a script can make up the length of a table
        const MAX_HINT: usize = 1 << 16;
        let hint = |len: usize| len.min(MAX_HINT) as c_int;
        self.take_slot()?;
        let was_in_tuple = std::mem::replace(&mut self.in_tuple, true);
        // SAFETY: promised in `new`. The table stays below the values pushed for it
        let filled = unsafe {
            lua_createtable(self.state, hint(list_len), hint(map_len)); // table
            fill(&mut TableFill::new(self.state, self))
        };
        self.in_tuple = was_in_tuple;
        filled
    }
}

impl Sink for StackSink {
    fn unit(&mut self) {
        self.push_value(LuaValue::Nil);
    }

    fn bool(&mut self, value: bool) {
        self.push_value(LuaValue::Boolean(value));
    }

    fn integer(&mut self, value: i64) {
        self.push_value(LuaValue::Integer(value));
    }

    fn float(&mut self, value: f64) {
        self.push_value(LuaValue::Number(value));
    }

    fn str(&mut self, value: &str) {
        self.push_value(LuaValue::String(value));
    }

    fn reference(&mut self, reference: ReflectReference) {
        self.push_value(LuaValue::Reference(reference));
    }

    fn type_index(&mut self, type_index: TypeIndex) {
        self.push_value(LuaValue::Type(Bound::Type(type_index)));
    }

    fn variant(&mut self, type_index: TypeIndex, variant_index: u32) {
        self.push_value(LuaValue::Type(Bound::Variant(EnumVariantRef {
            type_index,
            variant_index,
        })));
    }

    fn function(&mut self, function: Arc<dyn Callable>) {
        self.push_value(LuaValue::Function(function));
    }

    fn list(
        &mut self,
        size_hint: usize,
        fill: &mut dyn FnMut(&mut dyn ListSink) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        self.push_table(size_hint, 0, |table| fill(table))
    }

    fn map(
        &mut self,
        size_hint: usize,
        fill: &mut dyn FnMut(&mut dyn MapSink) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        self.push_table(0, size_hint, |table| fill(table))
    }

    fn table(&mut self, table: &dyn ArgTable, _: i64) -> Result<(), InteropError> {
        self.push_table(table.len(), 0, |copy| table.write_entries(copy))
    }

    fn multiple(
        &mut self,
        size_hint: usize,
        fill: &mut dyn FnMut(&mut dyn ListSink) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        if self.in_tuple {
            return self.list(size_hint, fill);
        }
        self.in_tuple = true;
        let filled = fill(self);
        self.in_tuple = false;
        filled
    }
}

/// The values of a tuple, each one more result.
impl ListSink for StackSink {
    fn push(&mut self, element: &mut SinkFill<'_>) -> Result<(), InteropError> {
        // SAFETY: promised in `new`
        unsafe { lua_reserve(self.state, 1)? };
        self.has_slot = true;
        element(self)
    }
}
