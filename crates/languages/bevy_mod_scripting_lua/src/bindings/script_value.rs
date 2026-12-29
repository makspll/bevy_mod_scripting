//! Lua values crossing into Rust and back, over the call protocol: Lua values are lent to calls as [`Arg`]s
//! (`with_value`), tables and functions as views, and results are written into Lua values by a [`Sink`] (`LuaSink`).
//! Only values kept past a call (callback arguments, functions retained by Rust) go through a [`ScriptValue`].

use std::{any::Any, cell::Cell, sync::Arc};

use bevy_mod_scripting_bindings::{
    Arg, ArgFunction, ArgTable, ArgVisitor, Args, Bound, Callable, EnumVariantRef, Frame, FromArg,
    FunctionId, Functions, InteropError, ListSink, MapSink, ReflectReference, ScriptValue, Sink,
    SinkFill, TypeIndex,
};
use bevy_platform::collections::HashMap;
use mlua::{AnyUserData, Function, Lua, MultiValue, Table, Value};

use super::reference::{LuaReflectReference, LuaTypeRef, LuaVariant};
use crate::IntoInteropError;

/// How deeply tables may nest when read by a call, deeper (i.e. cyclic) tables are an error instead of a stack
/// overflow.
pub const MAX_TABLE_DEPTH: usize = 128;

thread_local! {
    static TABLE_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// Counts a table being read on this thread, see [`MAX_TABLE_DEPTH`].
pub(crate) struct TableDepth;

impl TableDepth {
    pub(crate) fn enter() -> Result<Self, InteropError> {
        TABLE_DEPTH.with(|depth| {
            if depth.get() >= MAX_TABLE_DEPTH {
                return Err(InteropError::string(format!(
                    "tables nest deeper than {MAX_TABLE_DEPTH} levels, is the table cyclic?"
                )));
            }
            depth.set(depth.get() + 1);
            Ok(TableDepth)
        })
    }
}

impl Drop for TableDepth {
    fn drop(&mut self) {
        TABLE_DEPTH.with(|depth| depth.set(depth.get() - 1));
    }
}

/// Lends `value` to `visit` as an [`Arg`]: tables and functions as views, BMS' userdata as what they hold.
#[allow(
    clippy::unnecessary_cast,
    reason = "Lua's integer type differs between Lua versions"
)]
pub(crate) fn with_value(value: &Value, visit: &mut ArgVisitor<'_>) -> Result<(), InteropError> {
    match value {
        Value::Nil => visit(Arg::Unit),
        Value::Boolean(value) => visit(Arg::Bool(*value)),
        Value::Integer(value) => visit(Arg::Integer(*value as i64)),
        Value::Number(value) => visit(Arg::Float(*value)),
        Value::String(value) => visit(Arg::Str(
            &value.to_str().map_err(IntoInteropError::to_bms_error)?,
        )),
        Value::Table(table) => {
            // released once the table, and what's nested in it, is read
            let _depth = TableDepth::enter()?;
            visit(Arg::Table(&LuaTable(table)))
        }
        Value::Function(function) => visit(Arg::Function(&LuaFunction(function))),
        Value::UserData(userdata) => with_userdata(userdata, visit),
        other => Err(InteropError::string(format!(
            "a Lua {} can't be passed to Rust",
            other.type_name()
        ))),
    }
}

/// Lends a userdata made by BMS as what it holds.
fn with_userdata(userdata: &AnyUserData, visit: &mut ArgVisitor<'_>) -> Result<(), InteropError> {
    if let Ok(reference) = userdata.borrow::<LuaReflectReference>() {
        return visit(Arg::reference(&reference.0));
    }
    if let Ok(type_ref) = userdata.borrow::<LuaTypeRef>() {
        return visit(Arg::Type(type_ref.0));
    }
    if let Ok(variant) = userdata.borrow::<LuaVariant>() {
        return visit(Arg::Variant(variant.0.type_index, variant.0.variant_index));
    }
    Err(InteropError::str("this userdata can't be passed to Rust"))
}

/// Visits `value` unless it's nil, see [`ArgTable`].
fn visit_present(value: &Value, visit: &mut ArgVisitor<'_>) -> Result<bool, InteropError> {
    if value.is_nil() {
        return Ok(false);
    }
    with_value(value, visit).map(|()| true)
}

/// A table lent to a call: read when the target type asks, with raw accesses (no metamethods).
struct LuaTable<'a>(&'a Table);

impl ArgTable for LuaTable<'_> {
    fn len(&self) -> usize {
        self.0.raw_len()
    }

    fn with_index(&self, index: usize, visit: &mut ArgVisitor<'_>) -> Result<bool, InteropError> {
        let value: Value = self
            .0
            .raw_get(index as mlua::Integer + 1)
            .map_err(IntoInteropError::to_bms_error)?;
        visit_present(&value, visit)
    }

    fn with_key(&self, key: Arg<'_>, visit: &mut ArgVisitor<'_>) -> Result<bool, InteropError> {
        let value: Value = match key {
            Arg::Str(key) => self.0.raw_get(key),
            Arg::Integer(key) => self.0.raw_get(key as mlua::Integer),
            Arg::Float(key) => self.0.raw_get(key),
            Arg::Bool(key) => self.0.raw_get(key),
            _ => return Ok(false),
        }
        .map_err(IntoInteropError::to_bms_error)?;
        visit_present(&value, visit)
    }

    fn for_each(
        &self,
        visit: &mut dyn FnMut(Arg<'_>, Arg<'_>) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        for entry in self.0.pairs::<Value, Value>() {
            let (key, value) = entry.map_err(IntoInteropError::to_bms_error)?;
            with_value(&key, &mut |key| {
                with_value(&value, &mut |value| visit(key, value))
            })?;
        }
        Ok(())
    }
}

/// A function lent to a call.
struct LuaFunction<'a>(&'a Function);

impl ArgFunction for LuaFunction<'_> {
    fn call(
        &self,
        frame: &Frame<'_>,
        args: &dyn Args,
        sink: &mut dyn Sink,
    ) -> Result<(), InteropError> {
        call_function(self.0, frame, args, sink)
    }

    fn retain(&self) -> Arc<dyn Callable> {
        Arc::new(LuaCallable(self.0.clone()))
    }
}

/// A Lua function kept by Rust. Handed back to its own Lua state as itself (see [`function_into_lua`]).
pub(crate) struct LuaCallable(pub(crate) Function);

impl Callable for LuaCallable {
    fn call(
        &self,
        frame: &Frame<'_>,
        args: &dyn Args,
        sink: &mut dyn Sink,
    ) -> Result<(), InteropError> {
        call_function(&self.0, frame, args, sink)
    }

    fn as_any(&self) -> Option<&dyn Any> {
        Some(self)
    }
}

/// Calls a Lua function from Rust: the arguments become Lua values, its results are written into `sink` (several as
/// [`Sink::multiple`]).
fn call_function(
    function: &Function,
    frame: &Frame<'_>,
    args: &dyn Args,
    sink: &mut dyn Sink,
) -> Result<(), InteropError> {
    let lua = function.weak_lua().try_upgrade().ok_or(InteropError::str(
        "the Lua state of this function was closed",
    ))?;
    let mut values = MultiValue::with_capacity(args.len());
    for index in 0..args.len() {
        args.with_arg(index, &mut |arg| {
            // SAFETY: `ScriptValue` resolves nothing
            let value = unsafe { ScriptValue::from_arg(arg, (), frame) }?;
            values.push_back(into_lua(&lua, value)?);
            Ok(())
        })?;
    }
    let results: MultiValue = function
        .call(values)
        .map_err(IntoInteropError::to_bms_error)?;
    match results.len() {
        0 => {
            sink.unit();
            Ok(())
        }
        1 => write_value(&results[0], frame, sink),
        len => {
            let mut results = results.iter();
            sink.multiple(len, &mut |list| {
                for value in results.by_ref() {
                    list.push(&mut |sink| write_value(value, frame, sink))?;
                }
                Ok(())
            })
        }
    }
}

/// Writes a Lua value into `sink`, kept as it is (tables copied).
fn write_value(value: &Value, frame: &Frame<'_>, sink: &mut dyn Sink) -> Result<(), InteropError> {
    with_value(value, &mut |arg| {
        // SAFETY: `ScriptValue` resolves nothing
        unsafe { ScriptValue::from_arg(arg, (), frame) }?.write(sink)
    })
}

/// A kept value as a Lua value.
pub(crate) fn into_lua(lua: &Lua, value: ScriptValue) -> Result<Value, InteropError> {
    let mut sink = LuaSink::new(lua);
    value.write(&mut sink)?;
    sink.into_value()
}

/// A Lua value read as a kept value.
pub(crate) fn from_lua(value: &Value) -> Result<ScriptValue, InteropError> {
    let mut script_value = ScriptValue::Unit;
    with_value(value, &mut |arg| {
        // SAFETY: `ScriptValue` resolves nothing
        script_value = unsafe { ScriptValue::from_arg(arg, (), &Frame::default()) }?;
        Ok(())
    })?;
    Ok(script_value)
}

/// Writes values as Lua values: one, or several for [`Sink::multiple`] at the top of a function's results.
///
/// Scalar writes can't fail in the protocol, making a Lua value can: the first error is kept, and returned by
/// [`LuaSink::into_value`] / [`LuaSink::into_values`].
pub(crate) struct LuaSink<'lua> {
    lua: &'lua Lua,
    /// The first value written, kept inline: a sink of one value allocates nothing
    first: Option<Value>,
    /// The values written after the first (a function's several results)
    rest: MultiValue,
    /// Several values are kept as they are (a function's results), not made a table
    multiple: bool,
    error: Option<InteropError>,
}

impl<'lua> LuaSink<'lua> {
    /// A sink of one value.
    pub(crate) fn new(lua: &'lua Lua) -> Self {
        Self {
            lua,
            first: None,
            rest: MultiValue::new(),
            multiple: false,
            error: None,
        }
    }

    fn push_value(&mut self, value: Value) {
        match self.first {
            None => self.first = Some(value),
            Some(_) => self.rest.push_back(value),
        }
    }

    /// Whether at most one value was written.
    pub(crate) fn is_single(&self) -> bool {
        self.rest.is_empty()
    }

    /// A sink of a function's results: several values stay several.
    pub(crate) fn results(lua: &'lua Lua) -> Self {
        Self {
            multiple: true,
            ..Self::new(lua)
        }
    }

    fn push(&mut self, value: mlua::Result<Value>) {
        match value {
            Ok(value) => self.push_value(value),
            Err(error) => {
                self.error.get_or_insert(error.to_bms_error());
            }
        }
    }

    /// The value written, nil if none was.
    pub(crate) fn into_value(mut self) -> Result<Value, InteropError> {
        self.take_value()
    }

    /// [`Self::into_value`], leaving the sink empty for the next value.
    fn take_value(&mut self) -> Result<Value, InteropError> {
        let value = self.first.take();
        match self.error.take() {
            Some(error) => Err(error),
            None => Ok(value.unwrap_or(Value::Nil)),
        }
    }

    /// The value written by `fill`, for sinks reused for each element of a container.
    fn fill_value(&mut self, fill: &mut SinkFill<'_>) -> Result<Value, InteropError> {
        let filled = fill(self);
        // taken even if `fill` failed, so nothing is left for the next element
        let value = self.take_value();
        filled.and(value)
    }

    /// The values written.
    pub(crate) fn into_values(self) -> Result<MultiValue, InteropError> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let mut values = self.rest;
        if let Some(first) = self.first {
            values.push_front(first);
        }
        Ok(values)
    }
}

impl Sink for LuaSink<'_> {
    fn unit(&mut self) {
        self.push_value(Value::Nil);
    }

    fn bool(&mut self, value: bool) {
        self.push_value(Value::Boolean(value));
    }

    fn integer(&mut self, value: i64) {
        self.push_value(Value::Integer(value as mlua::Integer));
    }

    fn float(&mut self, value: f64) {
        self.push_value(Value::Number(value));
    }

    fn str(&mut self, value: &str) {
        let string = self.lua.create_string(value).map(Value::String);
        self.push(string);
    }

    fn reference(&mut self, reference: ReflectReference) {
        let userdata = self
            .lua
            .create_userdata(LuaReflectReference(reference))
            .map(Value::UserData);
        self.push(userdata);
    }

    fn type_index(&mut self, type_index: TypeIndex) {
        let userdata = self
            .lua
            .create_userdata(LuaTypeRef(type_index))
            .map(Value::UserData);
        self.push(userdata);
    }

    fn variant(&mut self, type_index: TypeIndex, variant_index: u32) {
        let variant = EnumVariantRef {
            type_index,
            variant_index,
        };
        let userdata = self
            .lua
            .create_userdata(LuaVariant(variant))
            .map(Value::UserData);
        self.push(userdata);
    }

    fn function(&mut self, function: Arc<dyn Callable>) {
        let function = function_into_lua(self.lua, function);
        self.push(function);
    }

    fn list(
        &mut self,
        size_hint: usize,
        fill: &mut dyn FnMut(&mut dyn ListSink) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        // NOTE: integer keys set in order go to the table's array part, where `pairs` yields them in order
        let table = self
            .lua
            .create_table_with_capacity(size_hint, 0)
            .map_err(IntoInteropError::to_bms_error)?;
        fill(&mut TableFill {
            sink: LuaSink::new(self.lua),
            table: &table,
            next: 1,
        })?;
        self.push_value(Value::Table(table));
        Ok(())
    }

    fn map(
        &mut self,
        size_hint: usize,
        fill: &mut dyn FnMut(&mut dyn MapSink) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        let table = self
            .lua
            .create_table_with_capacity(0, size_hint)
            .map_err(IntoInteropError::to_bms_error)?;
        fill(&mut TableFill {
            sink: LuaSink::new(self.lua),
            table: &table,
            next: 1,
        })?;
        self.push_value(Value::Table(table));
        Ok(())
    }

    fn multiple(
        &mut self,
        size_hint: usize,
        fill: &mut dyn FnMut(&mut dyn ListSink) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        if !self.multiple {
            return self.list(size_hint, fill);
        }
        self.rest.reserve(size_hint.saturating_sub(1));
        fill(&mut Multiple {
            sink: LuaSink::new(self.lua),
            results: self,
        })
    }
}

/// A table being filled by [`LuaSink::list`] or [`LuaSink::map`].
struct TableFill<'a> {
    /// Reused for each key and value
    sink: LuaSink<'a>,
    table: &'a Table,
    /// The key of the next element of a list
    next: usize,
}

impl ListSink for TableFill<'_> {
    fn push(&mut self, element: &mut SinkFill<'_>) -> Result<(), InteropError> {
        let value = self.sink.fill_value(element)?;
        self.table
            .raw_seti(self.next, value)
            .map_err(IntoInteropError::to_bms_error)?;
        self.next += 1;
        Ok(())
    }
}

impl MapSink for TableFill<'_> {
    fn insert(
        &mut self,
        key: &mut SinkFill<'_>,
        value: &mut SinkFill<'_>,
    ) -> Result<(), InteropError> {
        let (key, value) = (self.sink.fill_value(key)?, self.sink.fill_value(value)?);
        self.table
            .raw_set(key, value)
            .map_err(IntoInteropError::to_bms_error)
    }
}

/// The results of a function returning several values, each written as one more result.
struct Multiple<'a, 'lua> {
    /// Reused for each result
    sink: LuaSink<'lua>,
    results: &'a mut LuaSink<'lua>,
}

impl ListSink for Multiple<'_, '_> {
    fn push(&mut self, element: &mut SinkFill<'_>) -> Result<(), InteropError> {
        let value = self.sink.fill_value(element)?;
        self.results.push_value(value);
        Ok(())
    }
}

/// A function as a Lua function: one of this state's own handed back as itself, any other called through Rust.
pub(crate) fn function_into_lua(lua: &Lua, function: Arc<dyn Callable>) -> mlua::Result<Value> {
    if let Some(LuaCallable(own)) = function
        .as_any()
        .and_then(|function| function.downcast_ref::<LuaCallable>())
        && *own.weak_lua() == lua.weak()
    {
        return Ok(Value::Function(own.clone()));
    }
    super::native::native_function(lua, function, None).map(Value::Function)
}

/// The Lua functions made for the schema's functions in a state (`v:length()`, `Vec3.new`), made when first reached.
#[derive(Default)]
pub(crate) struct LuaFunctionCache(HashMap<(FunctionId, Option<Bound>), Function>);

/// The Lua function of the schema's `function`, bound to `bound` if given, made once per state.
pub(crate) fn member_function(
    lua: &Lua,
    functions: &Functions,
    function: FunctionId,
    bound: Option<Bound>,
) -> Result<Value, InteropError> {
    if let Some(cache) = lua.app_data_ref::<LuaFunctionCache>()
        && let Some(lua_function) = cache.0.get(&(function, bound))
    {
        return Ok(Value::Function(lua_function.clone()));
    }
    let callable = functions
        .get(function)
        .ok_or(InteropError::str("a function of the schema is missing"))?
        .callable
        .clone();
    let lua_function = super::native::native_function(lua, callable, bound)
        .map_err(IntoInteropError::to_bms_error)?;
    // the cache is created with the context, inserting app data here could panic if any is borrowed
    if let Some(mut cache) = lua.app_data_mut::<LuaFunctionCache>() {
        cache.0.insert((function, bound), lua_function.clone());
    }
    Ok(Value::Function(lua_function))
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn cyclic_and_too_deep_tables_are_errors() {
        /// Reads its argument as a kept value off the stack (see `native::StackTable`) and returns it
        struct Echo;
        impl Callable for Echo {
            fn call(
                &self,
                frame: &Frame<'_>,
                args: &dyn Args,
                sink: &mut dyn Sink,
            ) -> Result<(), InteropError> {
                args.with_arg(0, &mut |arg| {
                    // SAFETY: `ScriptValue` resolves nothing
                    unsafe { ScriptValue::from_arg(arg, (), frame) }?.write(sink)
                })
            }
        }
        let lua = Lua::new();
        let function = lua
            .create_function(|_, value: Value| Ok(from_lua(&value).err().map(|e| e.to_string())))
            .unwrap();
        lua.globals().set("capture", function).unwrap();
        let echo = super::super::native::native_function(&lua, Arc::new(Echo), None).unwrap();
        lua.globals().set("echo", echo).unwrap();
        let errors: Vec<String> = lua
            .load(
                r#"
                local cyclic = {}; cyclic.t = cyclic
                local function nest(n) local t = {} for _ = 1, n do t = { t } end return t end
                local errors = {}
                for _, t in ipairs({ cyclic, nest(1000), nest(100) }) do
                    table.insert(errors, capture(t) or "")
                    local ok, e = pcall(echo, t)
                    table.insert(errors, ok and "" or tostring(e))
                end
                -- read in place: lists by index, maps by `next`, nested tables too
                local list = echo({ 1, "a", { 2.5, true } })
                assert(list[1] == 1 and list[2] == "a" and list[3][1] == 2.5 and list[3][2] == true)
                local map = echo({ a = 1, b = { c = "d" } })
                assert(map.a == 1 and map.b.c == "d")
                return errors
                "#,
            )
            .eval()
            .unwrap();
        for error in &errors[..4] {
            assert!(error.contains("is the table cyclic?"), "{error}");
        }
        assert_eq!(errors[4..], ["", ""]);
        // the depth is released after errors as well
        assert_eq!(TABLE_DEPTH.with(Cell::get), 0);
    }

    #[test]
    fn values_round_trip() {
        let lua = Lua::new();
        let values: Vec<Value> = lua
            .load(r#"return { 1, 2.5, "text", true, { 1, 2, 3 }, { a = 1 }, function() end }"#)
            .eval()
            .unwrap();
        for value in values {
            let back = into_lua(&lua, from_lua(&value).unwrap()).unwrap();
            match (&value, &back) {
                (Value::Table(table), Value::Table(back)) => {
                    assert_eq!(table.raw_len(), back.raw_len())
                }
                // functions come back to their state as themselves
                _ => assert_eq!(value, back),
            }
        }
    }
}
