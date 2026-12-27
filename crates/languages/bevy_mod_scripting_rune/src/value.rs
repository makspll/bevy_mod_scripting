//! Rune values crossing into Rust and back, over the call protocol: Rune values are lent to calls as [`Arg`]s
//! ([`with_value`]), vectors, tuples and objects as tables, and results are written into Rune values by a [`Sink`]
//! ([`RuneSink`]). Only values kept past a call (callback arguments, the state store) go through a [`ScriptValue`].
use std::{any::Any as StdAny, sync::Arc};

use bevy_platform::collections::HashMap;

use bevy_mod_scripting_bindings::{
    Arg, ArgFunction, ArgTable, ArgVisitor, Args, Bound, Callable, EnumVariantRef, Frame, FromArg,
    FunctionId, InteropError, ListSink, MapSink, ReflectReference, ScriptSchema,
    ScriptTypeDescriptor, ScriptValue, Sink, SinkFill, TypeIndex,
};
use rune::{
    alloc,
    runtime::{Function, Object, OwnedTuple, SyncFunction, TypeHash, Value, VmResult},
};

use crate::{
    error::{IntoInteropError, RuneError, describe_vm_error},
    native::{RuneArgs, with_frame},
    types::{RuneFunction, RuneNamespace, RuneRef, RuneType, RuneVariant},
};

pub(crate) fn new_value<T: rune::Any>(value: T) -> Result<Value, InteropError> {
    Value::new(value).map_err(IntoInteropError::to_bms_error)
}

/// Lends `value` to `visit` as an [`Arg`]: vectors, tuples and objects as tables, BMS' types as what they hold.
pub(crate) fn with_value(value: &Value, visit: &mut ArgVisitor<'_>) -> Result<(), InteropError> {
    let hash = value.type_hash();
    // `()` is the empty tuple, an inline value which isn't borrowed as one
    if hash == <OwnedTuple as TypeHash>::HASH {
        return match value.borrow_ref::<OwnedTuple>() {
            Ok(tuple) if !tuple.is_empty() => visit(Arg::Table(&RuneList(&tuple))),
            _ => visit(Arg::Unit),
        };
    }
    if hash == <() as TypeHash>::HASH {
        return visit(Arg::Unit);
    }
    if hash == <bool as TypeHash>::HASH {
        return visit(Arg::Bool(
            rune::from_value(value.clone()).map_err(IntoInteropError::to_bms_error)?,
        ));
    }
    if hash == <i64 as TypeHash>::HASH {
        return visit(Arg::Integer(
            rune::from_value(value.clone()).map_err(IntoInteropError::to_bms_error)?,
        ));
    }
    if hash == <u64 as TypeHash>::HASH {
        let unsigned: u64 =
            rune::from_value(value.clone()).map_err(IntoInteropError::to_bms_error)?;
        return visit(Arg::Integer(unsigned as i64));
    }
    if hash == <f64 as TypeHash>::HASH {
        return visit(Arg::Float(
            rune::from_value(value.clone()).map_err(IntoInteropError::to_bms_error)?,
        ));
    }
    if hash == <alloc::String as TypeHash>::HASH {
        let string = value
            .borrow_string_ref()
            .map_err(IntoInteropError::to_bms_error)?;
        return visit(Arg::Str(&string));
    }
    if hash == <rune::runtime::Vec as TypeHash>::HASH {
        let vec = value
            .borrow_ref::<rune::runtime::Vec>()
            .map_err(IntoInteropError::to_bms_error)?;
        return visit(Arg::Table(&RuneList(&vec)));
    }
    if hash == <Object as TypeHash>::HASH {
        let object = value
            .borrow_ref::<Object>()
            .map_err(IntoInteropError::to_bms_error)?;
        return visit(Arg::Table(&RuneObject(&object)));
    }
    if hash == <RuneRef as TypeHash>::HASH {
        let reference = value
            .borrow_ref::<RuneRef>()
            .map_err(IntoInteropError::to_bms_error)?;
        return visit(Arg::reference(&reference.0));
    }
    if hash == <RuneType as TypeHash>::HASH {
        let type_ref = value
            .borrow_ref::<RuneType>()
            .map_err(IntoInteropError::to_bms_error)?;
        return visit(Arg::Type(type_ref.0));
    }
    if hash == <RuneVariant as TypeHash>::HASH {
        let variant = value
            .borrow_ref::<RuneVariant>()
            .map_err(IntoInteropError::to_bms_error)?;
        return visit(Arg::Variant(variant.0.type_index, variant.0.variant_index));
    }
    if hash == <RuneFunction as TypeHash>::HASH {
        let function = value
            .borrow_ref::<RuneFunction>()
            .map_err(IntoInteropError::to_bms_error)?;
        return match &function.0.first {
            None => visit(Arg::Function(&function.0.callable)),
            Some(_) => visit(Arg::Function(
                &(Arc::new(function.0.clone()) as Arc<dyn Callable>),
            )),
        };
    }
    if hash == <Function as TypeHash>::HASH {
        let function = value
            .borrow_ref::<Function>()
            .map_err(IntoInteropError::to_bms_error)?;
        return visit(Arg::Function(&RuneFunctionArg(&function)));
    }
    if hash == <RuneNamespace as TypeHash>::HASH {
        let namespace = value
            .borrow_ref::<RuneNamespace>()
            .map_err(IntoInteropError::to_bms_error)?;
        return visit(Arg::Table(&NamespaceTable(&namespace.0)));
    }
    Err(InteropError::external(RuneError(format!(
        "can't pass a value of type `{}` to a function",
        value.type_info()
    ))))
}

/// A vector or tuple lent to a call.
struct RuneList<'a>(&'a [Value]);

impl ArgTable for RuneList<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn with_index(&self, index: usize, visit: &mut ArgVisitor<'_>) -> Result<bool, InteropError> {
        match self.0.get(index) {
            Some(value) => with_value(value, visit).map(|()| true),
            None => Ok(false),
        }
    }

    fn with_key(&self, key: Arg<'_>, visit: &mut ArgVisitor<'_>) -> Result<bool, InteropError> {
        match key {
            Arg::Integer(index) => match usize::try_from(index) {
                Ok(index) => self.with_index(index, visit),
                Err(_) => Ok(false),
            },
            _ => Ok(false),
        }
    }

    fn for_each(
        &self,
        visit: &mut dyn FnMut(Arg<'_>, Arg<'_>) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        for (index, value) in self.0.iter().enumerate() {
            with_value(value, &mut |value| visit(Arg::Integer(index as i64), value))?;
        }
        Ok(())
    }
}

/// An object (`#{ a: 1 }`) lent to a call.
struct RuneObject<'a>(&'a Object);

impl ArgTable for RuneObject<'_> {
    fn len(&self) -> usize {
        0
    }

    fn with_index(&self, _: usize, _: &mut ArgVisitor<'_>) -> Result<bool, InteropError> {
        Ok(false)
    }

    fn with_key(&self, key: Arg<'_>, visit: &mut ArgVisitor<'_>) -> Result<bool, InteropError> {
        let value = match key {
            Arg::Str(key) => self.0.get(key),
            Arg::Integer(key) => self.0.get(key.to_string().as_str()),
            _ => None,
        };
        match value {
            Some(value) => with_value(value, visit).map(|()| true),
            None => Ok(false),
        }
    }

    fn for_each(
        &self,
        visit: &mut dyn FnMut(Arg<'_>, Arg<'_>) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        for (key, value) in self.0.iter() {
            with_value(value, &mut |value| visit(Arg::Str(key), value))?;
        }
        Ok(())
    }
}

/// A namespace lent to a call, as a map of its members.
struct NamespaceTable<'a>(&'a HashMap<String, ScriptValue>);

impl ArgTable for NamespaceTable<'_> {
    fn len(&self) -> usize {
        0
    }

    fn with_index(&self, _: usize, _: &mut ArgVisitor<'_>) -> Result<bool, InteropError> {
        Ok(false)
    }

    fn with_key(&self, key: Arg<'_>, visit: &mut ArgVisitor<'_>) -> Result<bool, InteropError> {
        match key {
            Arg::Str(key) => match self.0.get(key) {
                Some(value) => value.with_arg(visit).map(|()| true),
                None => Ok(false),
            },
            _ => Ok(false),
        }
    }

    fn for_each(
        &self,
        visit: &mut dyn FnMut(Arg<'_>, Arg<'_>) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        for (key, value) in self.0 {
            value.with_arg(&mut |value| visit(Arg::Str(key), value))?;
        }
        Ok(())
    }
}

/// A function from Rune lent to a call.
struct RuneFunctionArg<'a>(&'a Function);

impl ArgFunction for RuneFunctionArg<'_> {
    fn call(
        &self,
        frame: &Frame<'_>,
        args: &dyn Args,
        sink: &mut dyn Sink,
    ) -> Result<(), InteropError> {
        let result = self
            .0
            .call::<Value>(rune_args(args, frame)?)
            .into_result()
            .map_err(IntoInteropError::to_bms_error)?;
        write_value(&result, frame, sink)
    }

    fn retain(&self) -> Arc<dyn Callable> {
        let function = rune::alloc::clone::TryClone::try_clone(self.0)
            .map_err(|error| error.to_string())
            .and_then(|function| function.into_sync().map_err(|error| error.to_string()));
        match function {
            Ok(function) => Arc::new(RuneCallable(function)),
            Err(error) => Arc::new(Unretainable(format!(
                "this function can't be kept by BMS, closures can only capture numbers, strings, lists and maps of them: {error}"
            ))),
        }
    }
}

/// A function from Rune kept by Rust.
///
/// BMS stores and calls functions from any thread, so the function is a [`SyncFunction`], which Rune only makes of
/// functions which capture nothing but constants (numbers, strings, lists and maps of them).
pub(crate) struct RuneCallable(pub(crate) SyncFunction);

impl Callable for RuneCallable {
    fn call(
        &self,
        frame: &Frame<'_>,
        args: &dyn Args,
        sink: &mut dyn Sink,
    ) -> Result<(), InteropError> {
        let result = call_sync(&self.0, rune_args(args, frame)?, None)?;
        write_value(&result, frame, sink)
    }

    fn as_any(&self) -> Option<&dyn StdAny> {
        Some(self)
    }
}

/// A closure Rune couldn't make a [`SyncFunction`] of: calling it fails, saying why.
struct Unretainable(String);

impl Callable for Unretainable {
    fn call(&self, _: &Frame<'_>, _: &dyn Args, _: &mut dyn Sink) -> Result<(), InteropError> {
        Err(InteropError::external(RuneError(self.0.clone())))
    }
}

/// Calls a function which can be called from any thread, errors are described with the text of the script if it is
/// given, see [`describe_vm_error`].
pub fn call_sync(
    function: &SyncFunction,
    args: Vec<Value>,
    sources: Option<&rune::Sources>,
) -> Result<Value, InteropError> {
    vm_result(function.call::<Value>(args), sources)
}

/// Calls a Rune function, errors are described as for [`call_sync`].
pub fn call_function(
    function: &Function,
    args: Vec<Value>,
    sources: Option<&rune::Sources>,
) -> Result<Value, InteropError> {
    vm_result(function.call::<Value>(args), sources)
}

fn vm_result(
    result: VmResult<Value>,
    sources: Option<&rune::Sources>,
) -> Result<Value, InteropError> {
    result.into_result().map_err(|error| match sources {
        Some(sources) => describe_vm_error(&error, sources),
        None => error.to_bms_error(),
    })
}

/// The arguments of a call from Rust as Rune values.
fn rune_args(args: &dyn Args, frame: &Frame<'_>) -> Result<Vec<Value>, InteropError> {
    let mut values = Vec::with_capacity(args.len());
    for index in 0..args.len() {
        args.with_arg(index, &mut |arg| {
            // SAFETY: `ScriptValue` resolves nothing
            let value = unsafe { ScriptValue::from_arg(arg, (), frame) }?;
            values.push(to_rune(value)?);
            Ok(())
        })?;
    }
    Ok(values)
}

/// Writes a Rune value into `sink`, kept as it is (collections copied).
fn write_value(value: &Value, frame: &Frame<'_>, sink: &mut dyn Sink) -> Result<(), InteropError> {
    kept_value(value, frame)?.write(sink)
}

/// A Rune value kept as it is: an empty vector stays a list, which an empty table read as a map wouldn't.
fn kept_value(value: &Value, frame: &Frame<'_>) -> Result<ScriptValue, InteropError> {
    if value.type_hash() == <rune::runtime::Vec as TypeHash>::HASH
        && value
            .borrow_ref::<rune::runtime::Vec>()
            .map_err(IntoInteropError::to_bms_error)?
            .is_empty()
    {
        return Ok(ScriptValue::List(Vec::new()));
    }
    let mut script_value = ScriptValue::Unit;
    with_value(value, &mut |arg| {
        // SAFETY: `ScriptValue` resolves nothing
        script_value = unsafe { ScriptValue::from_arg(arg, (), frame) }?;
        Ok(())
    })?;
    Ok(script_value)
}

/// A kept value as a Rune value.
pub fn to_rune(value: ScriptValue) -> Result<Value, InteropError> {
    let mut sink = RuneSink::new();
    value.write(&mut sink)?;
    sink.into_value()
}

/// A Rune value read as a kept value.
pub fn from_rune(value: &Value) -> Result<ScriptValue, InteropError> {
    kept_value(value, &Frame::default())
}

/// The entries of a map, i.e. the one `import_namespace` returns, as a namespace whose functions are called with the
/// method syntax.
pub(crate) fn namespace_value(
    entries: Vec<(ScriptValue, ScriptValue)>,
) -> Result<Value, InteropError> {
    let members = entries
        .into_iter()
        .map(|(key, value)| match key {
            ScriptValue::String(name) => Ok((name.into_owned(), value)),
            _ => Err(InteropError::str("the names of a namespace are strings")),
        })
        .collect::<Result<_, _>>()?;
    new_value(RuneNamespace(Arc::new(members)))
}

/// Writes one value as a Rune value.
///
/// Scalar writes can't fail in the protocol, making a Rune value can: the first error is kept, and returned by
/// [`RuneSink::into_value`].
pub(crate) struct RuneSink {
    value: Option<Value>,
    /// A map is a namespace, see [`namespace_value`]
    namespace: bool,
    error: Option<InteropError>,
}

impl RuneSink {
    /// A sink of one value.
    pub(crate) fn new() -> Self {
        Self {
            value: None,
            namespace: false,
            error: None,
        }
    }

    /// A sink whose map is made a namespace, for `import_namespace`.
    pub(crate) fn namespace() -> Self {
        Self {
            namespace: true,
            ..Self::new()
        }
    }

    fn set(&mut self, value: Result<Value, InteropError>) {
        match value {
            Ok(value) => self.value = Some(value),
            Err(error) => {
                self.error.get_or_insert(error);
            }
        }
    }

    fn set_rune<E: IntoInteropError>(&mut self, value: Result<Value, E>) {
        self.set(value.map_err(IntoInteropError::to_bms_error))
    }

    /// The value written, unit if none was.
    pub(crate) fn into_value(self) -> Result<Value, InteropError> {
        match (self.error, self.value) {
            (Some(error), _) => Err(error),
            (None, Some(value)) => Ok(value),
            (None, None) => rune::to_value(()).map_err(IntoInteropError::to_bms_error),
        }
    }

    fn collect(
        size_hint: usize,
        fill: &mut dyn FnMut(&mut dyn ListSink) -> Result<(), InteropError>,
    ) -> Result<alloc::Vec<Value>, InteropError> {
        let mut values = RuneValues(
            alloc::Vec::try_with_capacity(size_hint).map_err(IntoInteropError::to_bms_error)?,
        );
        fill(&mut values)?;
        Ok(values.0)
    }
}

impl Sink for RuneSink {
    fn unit(&mut self) {
        self.set_rune(rune::to_value(()));
    }

    fn bool(&mut self, value: bool) {
        self.set_rune(rune::to_value(value));
    }

    fn integer(&mut self, value: i64) {
        self.set_rune(rune::to_value(value));
    }

    fn float(&mut self, value: f64) {
        self.set_rune(rune::to_value(value));
    }

    fn str(&mut self, value: &str) {
        let string = alloc::String::try_from(value)
            .map_err(IntoInteropError::to_bms_error)
            .and_then(|string| rune::to_value(string).map_err(IntoInteropError::to_bms_error));
        self.set(string);
    }

    fn reference(&mut self, reference: ReflectReference) {
        self.set(new_value(RuneRef(reference)));
    }

    fn type_index(&mut self, type_index: TypeIndex) {
        self.set(new_value(RuneType(type_index)));
    }

    fn variant(&mut self, type_index: TypeIndex, variant_index: u32) {
        self.set(new_value(RuneVariant(EnumVariantRef {
            type_index,
            variant_index,
        })));
    }

    fn function(&mut self, function: Arc<dyn Callable>) {
        self.set(new_value(RuneFunction(FunctionValue {
            callable: function,
            first: None,
        })));
    }

    fn list(
        &mut self,
        size_hint: usize,
        fill: &mut dyn FnMut(&mut dyn ListSink) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        let values = Self::collect(size_hint, fill)?;
        self.set_rune(Value::vec(values));
        Ok(())
    }

    fn map(
        &mut self,
        size_hint: usize,
        fill: &mut dyn FnMut(&mut dyn MapSink) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        if self.namespace {
            let mut map = ScriptValue::Unit;
            map.map(size_hint, fill)?;
            let ScriptValue::Map(entries) = map else {
                return Err(InteropError::str("a map wasn't written"));
            };
            self.set(namespace_value(entries));
            return Ok(());
        }
        let mut object = RuneMap(Object::new());
        fill(&mut object)?;
        self.set(new_value(object.0));
        Ok(())
    }

    fn multiple(
        &mut self,
        size_hint: usize,
        fill: &mut dyn FnMut(&mut dyn ListSink) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        let values = Self::collect(size_hint, fill)?;
        self.set_rune(Value::tuple(values));
        Ok(())
    }
}

/// The values of a vector or tuple being filled by a [`RuneSink`].
struct RuneValues(alloc::Vec<Value>);

impl ListSink for RuneValues {
    fn push(&mut self, element: &mut SinkFill<'_>) -> Result<(), InteropError> {
        let mut sink = RuneSink::new();
        element(&mut sink)?;
        self.0
            .try_push(sink.into_value()?)
            .map_err(IntoInteropError::to_bms_error)
    }
}

/// An object being filled by a [`RuneSink`]: its keys are strings, numbers and booleans are written as text.
struct RuneMap(Object);

impl MapSink for RuneMap {
    fn insert(
        &mut self,
        key: &mut SinkFill<'_>,
        value: &mut SinkFill<'_>,
    ) -> Result<(), InteropError> {
        let mut key_value = ScriptValue::Unit;
        key(&mut key_value)?;
        let key = match key_value {
            ScriptValue::String(key) => key.into_owned(),
            ScriptValue::Integer(key) => key.to_string(),
            ScriptValue::Float(key) => key.to_string(),
            ScriptValue::Bool(key) => key.to_string(),
            other => {
                return Err(InteropError::string(format!(
                    "Rune objects are keyed by strings, not by {other:?}"
                )));
            }
        };
        let mut sink = RuneSink::new();
        value(&mut sink)?;
        let key = alloc::String::try_from(key).map_err(IntoInteropError::to_bms_error)?;
        self.0
            .insert(key, sink.into_value()?)
            .map_err(IntoInteropError::to_bms_error)?;
        Ok(())
    }
}

/// What a function value is called with before the script's arguments.
#[derive(Clone)]
pub enum FirstArg {
    /// The receiver of a method taken as a value, `let f = v.length;`
    Receiver(ReflectReference),
    /// The type or variant of a shared function, `Vec3.new`
    Bound(Bound),
}

/// A function of BMS as a value in Rune, with what it's called with first if anything.
#[derive(Clone)]
pub struct FunctionValue {
    /// The function
    pub callable: Arc<dyn Callable>,
    /// Passed before the script's arguments
    pub first: Option<FirstArg>,
}

impl FunctionValue {
    /// What the function is called with first.
    pub(crate) fn first_arg(&self) -> Option<Arg<'_>> {
        self.first.as_ref().map(|first| match first {
            FirstArg::Receiver(reference) => Arg::reference(reference),
            FirstArg::Bound(bound) => bound.arg(),
        })
    }

    /// Calls the function with the values from Rune.
    pub(crate) fn call_values(&self, values: &[Value]) -> Result<Value, InteropError> {
        // a function from Rune is called with the values as they are
        if self.first.is_none()
            && let Some(RuneCallable(function)) = self
                .callable
                .as_any()
                .and_then(|function| function.downcast_ref::<RuneCallable>())
        {
            return call_sync(function, values.to_vec(), None);
        }
        with_frame(|frame, _| {
            let mut sink = RuneSink::new();
            self.callable
                .call(frame, &RuneArgs::new(self.first_arg(), values), &mut sink)?;
            sink.into_value()
        })
    }
}

/// The function with what it's called with first, i.e. the reference of a method taken as a value.
impl Callable for FunctionValue {
    fn call(
        &self,
        frame: &Frame<'_>,
        args: &dyn Args,
        sink: &mut dyn Sink,
    ) -> Result<(), InteropError> {
        match self.first_arg() {
            Some(first) => self
                .callable
                .call(frame, &PrependArgs { first, rest: args }, sink),
            None => self.callable.call(frame, args, sink),
        }
    }
}

/// `first`, then `rest`.
struct PrependArgs<'a> {
    first: Arg<'a>,
    rest: &'a dyn Args,
}

impl Args for PrependArgs<'_> {
    fn len(&self) -> usize {
        self.rest.len() + 1
    }

    fn with_arg(&self, index: usize, visit: &mut ArgVisitor<'_>) -> Result<(), InteropError> {
        match index {
            0 => visit(self.first),
            index => self.rest.with_arg(index - 1, visit),
        }
    }
}

/// The most arguments a function value can take to be called as `f(a, b)`, which is as many as Rune can make functions
/// for, see [`member_function`].
const MAX_CALLABLE_ARITY: usize = 5;

/// The schema's `function` as a Rune value, called with `first` first if given.
///
/// Functions which are values in scripts are called like any function, `f(a, b)`, when their number of arguments is
/// known and not variable: Rune checks that number, so arguments which have defaults have to be passed too. Other
/// functions (variadic ones, exports, functions from scripts) are [`RuneFunction`]s, which are called with
/// `f.call(a, b)`.
pub(crate) fn member_function(
    script_schema: &ScriptSchema,
    function: FunctionId,
    first: Option<FirstArg>,
) -> Result<Value, InteropError> {
    let registered = script_schema
        .functions
        .get(function)
        .ok_or(InteropError::str("a function of the schema is missing"))?;
    let params = &registered.signature.params;
    let variadic = params
        .iter()
        .any(|param| matches!(param.script_type, ScriptTypeDescriptor::Rest(_)));
    let arity = params.len().checked_sub(first.is_some() as usize);
    let function = FunctionValue {
        callable: registered.callable.clone(),
        first,
    };
    match arity {
        Some(arity) if !variadic && arity <= MAX_CALLABLE_ARITY => {
            callable_function(function, arity)
        }
        _ => new_value(RuneFunction(function)),
    }
}

/// Makes a Rune function which takes the given number of arguments, which Rune needs to know, from a function.
fn callable_function(function: FunctionValue, arity: usize) -> Result<Value, InteropError> {
    macro_rules! callable {
        ($($arg:ident),*) => {{
            Function::new(move |$($arg: Value),*| crate::error::vm(function.call_values(&[$($arg),*])))
        }};
    }
    let function = match arity {
        0 => callable!(),
        1 => callable!(a),
        2 => callable!(a, b),
        3 => callable!(a, b, c),
        4 => callable!(a, b, c, d),
        _ => callable!(a, b, c, d, e),
    };
    rune::to_value(function).map_err(IntoInteropError::to_bms_error)
}
