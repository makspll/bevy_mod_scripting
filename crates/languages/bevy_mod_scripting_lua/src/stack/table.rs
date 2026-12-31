//! Tables: their fields, and passing them to and from Rust. All raw: metamethods are ignored, so no script code runs.

use std::ffi::c_int;

use bevy_mod_scripting_bindings::{
    Arg, ArgTable, ArgVisitor, InteropError, ListSink, MapSink, SinkFill,
};
use mlua_sys::*;

use super::value::{LuaValue, StackSink, lua_push, lua_with_nested_value};
use crate::vm::VmData;

/// `[-0, +1, m]` Pushes `table[name]`, and returns its type (`LUA_TNIL` if there is none).
///
/// ```text
/// Stack: ..  ->  .. table[name]
/// ```
///
/// # Safety
/// See [`stack`](super). There is a table at the index `table`.
pub(crate) unsafe fn lua_raw_get_field(state: *mut lua_State, table: c_int, name: &str) -> c_int {
    // SAFETY: promised by the caller
    unsafe {
        let table = lua_absindex(state, table);
        lua_pushlstring(state, name.as_ptr().cast(), name.len()); // name
        lua_rawget(state, table) // table[name]
    }
}

/// `[-1, +0, m]` Pops a value, and stores it in `table[name]`.
///
/// ```text
/// Stack: .. value  ->  ..
/// ```
///
/// # Safety
/// See [`stack`](super). There is a table at the index `table`, and a value above it.
pub(crate) unsafe fn lua_raw_set_field(state: *mut lua_State, table: c_int, name: &str) {
    // SAFETY: promised by the caller
    unsafe {
        let table = lua_absindex(state, table);
        lua_pushlstring(state, name.as_ptr().cast(), name.len()); // value name
        lua_insert(state, -2); // name value
        lua_rawset(state, table); //
    }
}

/// What Lua 5.2 and 5.3 need above everything on the stack to call a finaliser: it, its userdata, and the slots each C function gets.
/// If they don't fit, the allocation which collects garbage raises an error over the Rust code making it.
#[cfg(any(feature = "lua52", feature = "lua53"))]
pub(super) const FINALISER_SLOTS: c_int = 2 + LUA_MINSTACK;

/// `[-0, +0, -]` Makes sure there is room to push `slots` values.
///
/// # Safety
/// `state` is valid. There may be no free slots.
pub(crate) unsafe fn lua_reserve(state: *mut lua_State, slots: c_int) -> Result<(), InteropError> {
    // mlua-sys emulates `lua_rawsetp` there. It asks for one more slot with `luaL_checkstack`, which adds `LUA_MINSTACK` and raises
    // an error if they don't fit
    #[cfg(any(feature = "lua51", feature = "luajit"))]
    let slots = slots + LUA_MINSTACK + 1;
    #[cfg(any(feature = "lua52", feature = "lua53"))]
    let slots = slots + FINALISER_SLOTS;
    // SAFETY: promised by the caller, returns 0 instead of raising an error
    match unsafe { lua_checkstack(state, slots) } {
        0 => Err(InteropError::str("too many values on the Lua stack")),
        _ => Ok(()),
    }
}

/// How deeply tables can nest when Rust reads them: reading a cyclic one is an error instead of a stack overflow.
const MAX_TABLE_DEPTH: usize = 128;

/// A table lent to Rust, read where it is.
pub(super) struct StackTable {
    state: *mut lua_State,
    /// Absolute
    index: c_int,
    /// How many tables it is in
    depth: usize,
}

impl StackTable {
    /// `[-0, +0, -]` The table at `index`, which is inside of `depth` others.
    ///
    /// # Safety
    /// See [`stack`](super). There is a table at `index`, which stays there while this is used. No script is running (see
    /// `VmData::in_script`).
    pub(super) unsafe fn new(
        state: *mut lua_State,
        index: c_int,
        depth: usize,
    ) -> Result<Self, InteropError> {
        if depth >= MAX_TABLE_DEPTH {
            return Err(InteropError::string(format!(
                "tables nest deeper than {MAX_TABLE_DEPTH} levels, is the table cyclic?"
            )));
        }
        Ok(Self {
            state,
            // SAFETY: promised by the caller
            index: unsafe { lua_absindex(state, index) },
            depth,
        })
    }

    /// `[-1, +0, -]` Visits the value on top unless it is nil, and removes it.
    ///
    /// ```text
    /// Stack: .. value  ->  ..
    /// ```
    ///
    /// # Safety
    /// There is a value on top, above the table.
    unsafe fn lua_visit_top(&self, visit: &mut ArgVisitor<'_>) -> Result<bool, InteropError> {
        let (state, depth) = (self.state, self.depth + 1);
        // SAFETY: promised by the caller and in `new`
        unsafe {
            let value = lua_gettop(state);
            let visited = match lua_type(state, value) {
                LUA_TNIL => Ok(false),
                _ => lua_with_nested_value(state, value, depth, visit).map(|()| true),
            };
            lua_remove(state, value); //
            visited
        }
    }
}

impl ArgTable for StackTable {
    fn len(&self) -> usize {
        // SAFETY: promised in `new`
        unsafe { lua_rawlen(self.state, self.index) }
    }

    fn list_start(&self) -> Option<i64> {
        Some(1)
    }

    fn with_index(&self, index: usize, visit: &mut ArgVisitor<'_>) -> Result<bool, InteropError> {
        // SAFETY: promised in `new`, Lua counts from 1
        unsafe {
            lua_reserve(self.state, 1)?;
            lua_rawgeti(self.state, self.index, index as lua_Integer + 1); // value
            self.lua_visit_top(visit) //
        }
    }

    fn with_key(&self, key: Arg<'_>, visit: &mut ArgVisitor<'_>) -> Result<bool, InteropError> {
        let state = self.state;
        let key = match key {
            Arg::Bool(key) => LuaValue::Boolean(key),
            Arg::Integer(key) => LuaValue::Integer(key),
            Arg::Float(key) => LuaValue::Number(key),
            Arg::Str(key) => LuaValue::String(key),
            _ => return Ok(false),
        };
        // SAFETY: promised in `new`
        unsafe {
            lua_reserve(state, 1)?;
            lua_push(state, key)?; // key
            lua_rawget(state, self.index); // value
            self.lua_visit_top(visit) //
        }
    }

    fn for_each(
        &self,
        visit: &mut dyn FnMut(Arg<'_>, Arg<'_>) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        let (state, depth) = (self.state, self.depth + 1);
        // SAFETY: promised in `new`. `lua_next` only raises an error for keys which aren't in the table, and it gets the ones it
        // returned. Only a script called by `visit` can remove them, which is checked
        unsafe {
            let data = VmData::of(state);
            lua_reserve(state, 3)?;
            lua_pushnil(state); // key
            while lua_next(state, self.index) != 0 {
                // key value
                let value = lua_gettop(state);
                let key = value - 1;
                let runs = data.runs();
                let visited = lua_with_nested_value(state, key, depth, &mut |key| {
                    lua_with_nested_value(state, value, depth, &mut |value| visit(key, value))
                }); // key value results..
                lua_remove(state, value); // key results..
                if visited.is_err() {
                    lua_remove(state, key); // results..
                    return visited;
                }
                if lua_gettop(state) != key {
                    lua_reserve(state, 3)?;
                    lua_pushvalue(state, key); // key results.. key
                    lua_remove(state, key); // results.. key
                }
                if data.runs() != runs {
                    lua_pushvalue(state, -1); // results.. key key
                    let kind = lua_rawget(state, self.index); // results.. key value
                    lua_pop(state, 1); // results.. key
                    if kind == LUA_TNIL {
                        lua_pop(state, 1); // results..
                        return Err(InteropError::str(
                            "a table was changed by a function called while reading it",
                        ));
                    }
                }
            }
            // `lua_next` popped the last key
            Ok(())
        }
    }
}

/// Fills the table on top of the stack with what Rust writes.
pub(super) struct TableFill<'a> {
    state: *mut lua_State,
    /// Where the table is
    table: c_int,
    /// How many elements were pushed to it as a list
    len: lua_Integer,
    sink: &'a mut StackSink,
}

impl<'a> TableFill<'a> {
    /// `[-0, +0, -]` Fills the table on top, `sink` pushes the values.
    ///
    /// # Safety
    /// See [`stack`](super). There is a table on top, which stays where it is while this is used. `sink` pushes to the same stack.
    pub(super) unsafe fn new(state: *mut lua_State, sink: &'a mut StackSink) -> Self {
        Self {
            state,
            // SAFETY: promised by the caller
            table: unsafe { lua_gettop(state) },
            len: 0,
            sink,
        }
    }
}

impl ListSink for TableFill<'_> {
    fn push(&mut self, element: &mut SinkFill<'_>) -> Result<(), InteropError> {
        self.sink.push_one(element)?; // element
        self.len += 1;
        // SAFETY: promised in `new`
        unsafe { lua_rawseti(self.state, self.table, self.len) }; //
        Ok(())
    }
}

impl MapSink for TableFill<'_> {
    fn insert(
        &mut self,
        key: &mut SinkFill<'_>,
        value: &mut SinkFill<'_>,
    ) -> Result<(), InteropError> {
        let state = self.state;
        self.sink.push_one(key)?; // key
        // SAFETY: promised in `new`
        let invalid = unsafe {
            match lua_type(state, -1) {
                LUA_TNIL => true,
                LUA_TNUMBER => lua_tonumber(state, -1).is_nan(),
                _ => false,
            }
        };
        if invalid {
            // setting it would raise an error
            return Err(InteropError::str(
                "nil and NaN can't be keys of a Lua table",
            ));
        }
        self.sink.push_one(value)?; // key value
        // SAFETY: promised in `new`
        unsafe { lua_rawset(state, self.table) }; //
        Ok(())
    }
}
