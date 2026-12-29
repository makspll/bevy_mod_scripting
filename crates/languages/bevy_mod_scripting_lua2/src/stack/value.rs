//! Values crossing between Rust and the stack, over the call protocol. Only nil, booleans, numbers and strings for now,
//! anything else is an error.

use std::{
    ffi::{CStr, c_int},
    slice, str,
    sync::Arc,
};

use bevy_mod_scripting_bindings::{
    Arg, ArgVisitor, Args, Callable, InteropError, ListSink, MapSink, ReflectReference, Sink,
    SinkFill, TypeIndex,
};
use mlua_sys::*;

/// `[-0, +0, -]` Lends the value at `index` to `visit`. Strings are borrowed from Lua, which keeps them as long as they are on
/// the stack.
///
/// # Safety
/// See [`stack`](super). There is a value at `index`, and `visit` leaves it there.
pub(crate) unsafe fn lua_with_value(
    state: *mut lua_State,
    index: c_int,
    visit: &mut ArgVisitor<'_>,
) -> Result<(), InteropError> {
    // SAFETY: promised by the caller
    unsafe {
        match lua_type(state, index) {
            LUA_TNIL => visit(Arg::Unit),
            LUA_TBOOLEAN => visit(Arg::Bool(lua_toboolean(state, index) != 0)),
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
            other => {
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

/// `[-0, +1, -]` Pushes `value`. If it can't be passed to Lua, there may be nothing or part of it on the stack.
///
/// ```text
/// Stack: ..  ->  .. value
/// ```
///
/// # Safety
/// See [`stack`](super), but there may be no free slots. No script is running (see `VmData::in_script`).
pub(crate) unsafe fn lua_push_value(
    state: *mut lua_State,
    value: Arg<'_>,
) -> Result<(), InteropError> {
    // SAFETY: promised by the caller, `lua_checkstack` returns 0 instead of raising an error
    let mut sink = unsafe {
        if lua_checkstack(state, 1) == 0 {
            return Err(InteropError::str("too many values on the Lua stack"));
        }
        StackSink::new(state)
    };
    value.write(&mut sink)?;
    sink.finish().map(|_| ())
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
    /// In a tuple, one inside of it is a list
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

    fn unsupported(&mut self, kind: &str) {
        self.error.get_or_insert_with(|| unsupported(kind));
    }
}

fn unsupported(kind: &str) -> InteropError {
    InteropError::string(format!("{kind} can't be passed to Lua yet"))
}

impl Sink for StackSink {
    fn unit(&mut self) {
        // SAFETY: promised in `new`
        unsafe { lua_pushnil(self.state) };
    }

    fn bool(&mut self, value: bool) {
        // SAFETY: promised in `new`
        unsafe { lua_pushboolean(self.state, value.into()) };
    }

    fn integer(&mut self, value: i64) {
        // SAFETY: promised in `new`
        unsafe { lua_pushinteger(self.state, value) };
    }

    fn float(&mut self, value: f64) {
        // SAFETY: promised in `new`
        unsafe { lua_pushnumber(self.state, value) };
    }

    fn str(&mut self, value: &str) {
        // SAFETY: promised in `new`, Lua copies the string
        unsafe { lua_pushlstring(self.state, value.as_ptr().cast(), value.len()) };
    }

    fn reference(&mut self, _: ReflectReference) {
        self.unsupported("a reference");
    }

    fn type_index(&mut self, _: TypeIndex) {
        self.unsupported("a type");
    }

    fn variant(&mut self, _: TypeIndex, _: u32) {
        self.unsupported("an enum variant");
    }

    fn function(&mut self, _: Arc<dyn Callable>) {
        self.unsupported("a function");
    }

    fn list(
        &mut self,
        _: usize,
        _: &mut dyn FnMut(&mut dyn ListSink) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        Err(unsupported("a list"))
    }

    fn map(
        &mut self,
        _: usize,
        _: &mut dyn FnMut(&mut dyn MapSink) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        Err(unsupported("a map"))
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
        // SAFETY: promised in `new`, returns 0 instead of raising an error
        if unsafe { lua_checkstack(self.state, 1) } == 0 {
            return Err(InteropError::str("too many results"));
        }
        element(self)
    }
}
