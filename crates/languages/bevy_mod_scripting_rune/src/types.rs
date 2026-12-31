//! The types scripts see: references, types, variants, namespaces and functions, and how their members are resolved.
//!
//! Rune resolves `v.name` and `v.name()` by the hash of the name, in a table fixed when the context is built.
//! There is no fallback for names it doesn't know, so every identifier in the script is registered as a method and a field
//! of each of the types here, see [`register_types`] and [`crate::names`]. `v["name"]` never needs that, it goes through
//! the index protocol, which gets the name as a value.
//!
//! Members are looked up in the schema, the same in every language (see [`bevy_mod_scripting_bindings::index`] and
//! [`mod@bevy_mod_scripting_bindings::lookup`]).
use std::{cmp::Ordering, collections::BTreeSet, sync::Arc};

use bevy_mod_scripting_bindings::{
    Arg, Callable, EnumVariantRef, Frame, Indexed, InteropError, LookupOn, ReflectReference,
    ScriptMember, ScriptSchema, ScriptValue, TypeIndex, index, lookup,
};
use bevy_mod_scripting_bindings_domain::ScriptOperatorNames;
use bevy_platform::collections::HashMap;
use rune::{
    Any, ContextError, Module,
    alloc::fmt::TryWrite,
    runtime::{Formatter, InstAddress, Memory, Output, Protocol, Value, VmResult},
};

use crate::{
    error::vm,
    native::{RuneArgs, schema_of, with_frame},
    value::{
        FirstArg, FunctionValue, RuneSink, from_rune, member_function, new_value, to_rune,
        with_value,
    },
};

/// A reference to a reflected value, any value which is registered in the type registry can be interacted with using this type, see [`ScriptValue::Reference`].
#[derive(Any, Clone)]
#[rune(item = ::bms, name = Ref)]
pub struct RuneRef(pub ReflectReference);

/// A type itself, i.e. `Vec3`. Its members are the type's static members, see [`ScriptValue::Type`].
#[derive(Any, Clone, Copy)]
#[rune(item = ::bms, name = Type)]
pub struct RuneType(pub TypeIndex);

/// A variant of an enum, i.e. `SimpleEnum.Unit`. Its members are its enum's variant functions, see
/// [`ScriptValue::Variant`].
#[derive(Any, Clone, Copy)]
#[rune(item = ::bms, name = Variant)]
pub struct RuneVariant(pub EnumVariantRef);

/// The values of a namespace, as returned by `import_namespace`, whose functions can be called with the method syntax.
#[derive(Any, Clone)]
#[rune(item = ::bms, name = Namespace)]
pub struct RuneNamespace(pub Arc<HashMap<String, ScriptValue>>);

/// A function from BMS, call it with `f.call(..)`.
#[derive(Any, Clone)]
#[rune(item = ::bms, name = Function)]
pub struct RuneFunction(pub FunctionValue);

/// An iterator over a reference.
#[derive(Any)]
#[rune(item = ::bms, name = Iter)]
pub struct RuneIter(Arc<dyn Callable>);

/// The function `name` of values of `type_index` (operators, `iter`, `display`): its own, else its groups'.
pub(crate) fn value_function(
    script_schema: &ScriptSchema,
    type_index: TypeIndex,
    name: &'static str,
) -> Result<Arc<dyn Callable>, InteropError> {
    let function = script_schema
        .symbol(name)
        .and_then(|symbol| lookup(script_schema, LookupOn::Value(type_index), symbol));
    match function {
        Some(ScriptMember::Function(function)) => script_schema
            .functions
            .get(function)
            .map(|function| function.callable.clone())
            .ok_or(InteropError::str("a function of the schema is missing")),
        _ => Err(InteropError::string(format!(
            "values of this type have no function `{name}`"
        ))),
    }
}

/// Calls the function `name` of `reference`'s type with it and `other` if given, writing the result into `sink`.
fn call_value_function(
    frame: &Frame<'_>,
    script_schema: Option<&ScriptSchema>,
    reference: &ReflectReference,
    name: &'static str,
    other: Option<&Value>,
    sink: &mut dyn bevy_mod_scripting_bindings::Sink,
) -> Result<(), InteropError> {
    let function = value_function(
        schema_of(script_schema)?,
        reference.place().end_type(),
        name,
    )?;
    let other = other.map(std::slice::from_ref).unwrap_or_default();
    function.call(
        frame,
        &RuneArgs::new(Some(Arg::reference(reference)), other),
        sink,
    )
}

/// What `key` is on a reference: a method, bound to the reference, else the value reached.
fn ref_member(this: &RuneRef, key: Arg<'_>) -> Result<Value, InteropError> {
    with_frame(|frame, script_schema| match index(frame, &this.0, key)? {
        Indexed::Function(function) => member_function(
            schema_of(script_schema)?,
            function,
            Some(FirstArg::Receiver(this.0.clone())),
        ),
        Indexed::Value(reached) => {
            let mut sink = RuneSink::new();
            frame.reprs()?.get(frame, &reached, &mut sink)?;
            sink.into_value()
        }
    })
}

/// `v[key] = value`, `v.name = value`.
fn set_ref_member(this: &RuneRef, key: Arg<'_>, value: &Value) -> Result<(), InteropError> {
    with_frame(|frame, _| {
        let Indexed::Value(reached) = index(frame, &this.0, key)? else {
            return Err(InteropError::str("a method can't be assigned to"));
        };
        let reprs = frame.reprs()?;
        with_value(value, &mut |value| reprs.set(frame, &reached, value))
    })
}

/// What `key` is on a reference, the key given as a Rune value.
fn ref_member_of(this: &RuneRef, key: &Value) -> Result<Value, InteropError> {
    let mut member = None;
    with_value(key, &mut |key| {
        member = Some(ref_member(this, key)?);
        Ok(())
    })?;
    member.ok_or(InteropError::str("the key wasn't read"))
}

/// What a name is on a type or variant.
fn static_member(on: LookupOn, name: &str) -> Result<Value, InteropError> {
    with_frame(|_, script_schema| {
        let script_schema = schema_of(script_schema)?;
        match script_schema
            .symbol(name)
            .and_then(|symbol| lookup(script_schema, on, symbol))
        {
            Some(ScriptMember::Function(function)) => {
                member_function(script_schema, function, None)
            }
            Some(ScriptMember::Shared { function, bound }) => {
                member_function(script_schema, function, Some(FirstArg::Bound(bound)))
            }
            Some(ScriptMember::Variant(variant)) => new_value(RuneVariant(variant)),
            None => Err(InteropError::string(format!("no member {name:?}"))),
        }
    })
}

/// What a name is in a namespace.
fn namespace_member(this: &RuneNamespace, name: &str) -> Result<Value, InteropError> {
    match this.0.get(name) {
        Some(value) => to_rune(value.clone()),
        None => Err(InteropError::string(format!(
            "the namespace has no member `{name}`"
        ))),
    }
}

/// The name a Rune value is, for the index protocol of types and namespaces.
fn name_of(key: &Value, what: &'static str) -> Result<String, InteropError> {
    match from_rune(key)? {
        ScriptValue::String(name) => Ok(name.into_owned()),
        _ => Err(InteropError::string(format!(
            "{what} are indexed with names"
        ))),
    }
}

/// Makes a raw Rune function from one which takes the values on the stack, the first of which is the receiver of a method.
pub fn call_raw<F>(
    f: F,
) -> impl Fn(&mut dyn Memory, InstAddress, usize, Output) -> VmResult<()> + Send + Sync + 'static
where
    F: Fn(&[Value]) -> Result<Value, InteropError> + Send + Sync + 'static,
{
    move |stack: &mut dyn Memory, addr: InstAddress, count: usize, out: Output| {
        let result = {
            let values = rune::vm_try!(stack.slice_at(addr, count));
            vm(f(values))
        };
        let value = rune::vm_try!(result);
        rune::vm_try!(out.store(stack, value));
        VmResult::Ok(())
    }
}

/// Calls the function `member` with `args`, if it is one.
fn call_script_value(
    member: ScriptValue,
    name: &str,
    frame: &Frame<'_>,
    args: &RuneArgs<'_>,
    sink: &mut RuneSink,
) -> Result<(), InteropError> {
    match member {
        ScriptValue::Function(function) => function.call(frame, args, sink),
        _ => Err(InteropError::string(format!(
            "the member `{name}` is not a function"
        ))),
    }
}

/// Calls the static member `name` of a type or variant with `rest`.
fn call_static(
    frame: &Frame<'_>,
    script_schema: Option<&ScriptSchema>,
    on: LookupOn,
    name: &str,
    rest: &[Value],
    sink: &mut RuneSink,
) -> Result<(), InteropError> {
    let script_schema = schema_of(script_schema)?;
    let (function, first) = match script_schema
        .symbol(name)
        .and_then(|symbol| lookup(script_schema, on, symbol))
    {
        Some(ScriptMember::Function(function)) => (function, None),
        Some(ScriptMember::Shared { function, bound }) => (function, Some(bound.arg())),
        _ => {
            return Err(InteropError::string(format!(
                "no function {name:?} to call"
            )));
        }
    };
    script_schema
        .functions
        .get(function)
        .ok_or(InteropError::str("a function of the schema is missing"))?
        .callable
        .call(frame, &RuneArgs::new(first, rest), sink)
}

/// `v.name(..)`: the method `name` of a reference, with the reference first, or the static member of a type or
/// variant, or the function of a namespace.
pub(crate) fn call_member(
    name: &str,
    values: &[Value],
    sink: impl FnOnce() -> RuneSink,
) -> Result<Value, InteropError> {
    let (receiver, rest) = values
        .split_first()
        .ok_or(InteropError::str("a method needs a receiver"))?;
    with_frame(|frame, script_schema| {
        let mut sink = sink();
        if let Ok(this) = receiver.borrow_ref::<RuneRef>() {
            match index(frame, &this.0, Arg::Str(name))? {
                Indexed::Function(function) => schema_of(script_schema)?
                    .functions
                    .get(function)
                    .ok_or(InteropError::str("a function of the schema is missing"))?
                    .callable
                    .call(
                        frame,
                        &RuneArgs::new(Some(Arg::reference(&this.0)), rest),
                        &mut sink,
                    )?,
                Indexed::Value(reached) => {
                    let mut member = ScriptValue::Unit;
                    frame.reprs()?.get(frame, &reached, &mut member)?;
                    call_script_value(member, name, frame, &RuneArgs::new(None, rest), &mut sink)?
                }
            }
        } else if let Ok(this) = receiver.borrow_ref::<RuneType>() {
            call_static(
                frame,
                script_schema,
                LookupOn::Type(this.0),
                name,
                rest,
                &mut sink,
            )?
        } else if let Ok(this) = receiver.borrow_ref::<RuneVariant>() {
            call_static(
                frame,
                script_schema,
                LookupOn::Variant(this.0),
                name,
                rest,
                &mut sink,
            )?
        } else if let Ok(this) = receiver.borrow_ref::<RuneNamespace>() {
            let member = this.0.get(name).cloned().ok_or_else(|| {
                InteropError::string(format!("the namespace has no member `{name}`"))
            })?;
            call_script_value(member, name, frame, &RuneArgs::new(None, rest), &mut sink)?
        } else {
            return Err(InteropError::str("unsupported receiver"));
        }
        sink.into_value()
    })
}

/// How the result of the function `name` is written, the namespaces `import_namespace` returns can call their functions
/// with the method syntax.
pub(crate) fn sink_for(name: &str) -> fn() -> RuneSink {
    if name == "import_namespace" {
        RuneSink::namespace
    } else {
        RuneSink::new
    }
}

/// Applies an operator to numbers like Rune does, a float with an integer gives a float, or to references through BMS.
fn apply_operator(
    frame: &Frame<'_>,
    script_schema: Option<&ScriptSchema>,
    operator: ScriptOperatorNames,
    lhs: ScriptValue,
    rhs: &Value,
) -> Result<ScriptValue, InteropError> {
    use ScriptOperatorNames::*;
    if let ScriptValue::Reference(reference) = &lhs {
        let mut out = ScriptValue::Unit;
        call_value_function(
            frame,
            script_schema,
            reference,
            operator.script_function_name(),
            Some(rhs),
            &mut out,
        )?;
        return Ok(out);
    }
    let floats = match (&lhs, &from_rune(rhs)?) {
        (ScriptValue::Integer(a), ScriptValue::Integer(b)) => {
            let out = match operator {
                Addition => a.checked_add(*b),
                Subtraction => a.checked_sub(*b),
                Multiplication => a.checked_mul(*b),
                Division => a.checked_div(*b),
                Remainder => a.checked_rem(*b),
                _ => None,
            };
            return out
                .map(ScriptValue::Integer)
                .ok_or(InteropError::str("integer overflow or division by zero"));
        }
        (ScriptValue::Float(a), ScriptValue::Float(b)) => (*a, *b),
        (ScriptValue::Integer(a), ScriptValue::Float(b)) => (*a as f64, *b),
        (ScriptValue::Float(a), ScriptValue::Integer(b)) => (*a, *b as f64),
        _ => return Err(InteropError::str("unsupported operands")),
    };
    let (a, b) = floats;
    Ok(ScriptValue::Float(match operator {
        Addition => a + b,
        Subtraction => a - b,
        Multiplication => a * b,
        Division => a / b,
        Remainder => a % b,
        _ => return Err(InteropError::str("unsupported operator")),
    }))
}

/// `v.name += x`, `v.0 += x` and the other compound assignments, the result of the operator is assigned to the member.
fn assign_member(
    operator: ScriptOperatorNames,
    this: &RuneRef,
    key: Arg<'_>,
    value: &Value,
) -> Result<(), InteropError> {
    with_frame(|frame, script_schema| {
        let Indexed::Value(reached) = index(frame, &this.0, key)? else {
            return Err(InteropError::str("a method can't be assigned to"));
        };
        let reprs = frame.reprs()?;
        let mut current = ScriptValue::Unit;
        reprs.get(frame, &reached, &mut current)?;
        let result = apply_operator(frame, script_schema, operator, current, value)?;
        result.with_arg(&mut |result| reprs.set(frame, &reached, result))
    })
}

/// The compound assignments supported on members, see [`assign_member`].
const COMPOUND_ASSIGNMENTS: [(&Protocol, ScriptOperatorNames); 5] = [
    (&Protocol::ADD_ASSIGN, ScriptOperatorNames::Addition),
    (&Protocol::SUB_ASSIGN, ScriptOperatorNames::Subtraction),
    (&Protocol::MUL_ASSIGN, ScriptOperatorNames::Multiplication),
    (&Protocol::DIV_ASSIGN, ScriptOperatorNames::Division),
    (&Protocol::REM_ASSIGN, ScriptOperatorNames::Remainder),
];

/// How many fields of tuples can be accessed with `v.0`, `v.1`, .. the others with `v[16]` etc.
const TUPLE_FIELDS: usize = 16;

/// The operator's function of the reference's type, with the reference first.
fn binary(operator: ScriptOperatorNames, this: &RuneRef, other: &Value) -> VmResult<Value> {
    vm(with_frame(|frame, script_schema| {
        let mut sink = RuneSink::new();
        call_value_function(
            frame,
            script_schema,
            &this.0,
            operator.script_function_name(),
            Some(other),
            &mut sink,
        )?;
        sink.into_value()
    }))
}

/// Calls the operator's function of the reference's type with the reference and `other`, a boolean.
fn compare(
    operator: ScriptOperatorNames,
    this: &ReflectReference,
    other: &Value,
) -> Result<bool, InteropError> {
    with_frame(|frame, script_schema| {
        let mut out = ScriptValue::Unit;
        call_value_function(
            frame,
            script_schema,
            this,
            operator.script_function_name(),
            Some(other),
            &mut out,
        )?;
        Ok(matches!(out, ScriptValue::Bool(true)))
    })
}

/// Like in Lua, values of different kinds are never equal; variants are compared by their group's `eq`.
fn same_reference(this: &RuneRef, other: &Value) -> Result<bool, InteropError> {
    if let Ok(variant) = other.borrow_ref::<RuneVariant>() {
        let this = new_value(this.clone())?;
        return variant_eq(variant.0, &this);
    }
    if other.borrow_ref::<RuneRef>().is_err() {
        return Ok(false);
    }
    compare(ScriptOperatorNames::Equality, &this.0, other)
}

/// The variant group's `eq`, with the variant first.
fn variant_eq(variant: EnumVariantRef, other: &Value) -> Result<bool, InteropError> {
    with_frame(|frame, script_schema| {
        let script_schema = schema_of(script_schema)?;
        let eq = script_schema
            .symbol("eq")
            .and_then(|symbol| lookup(script_schema, LookupOn::Variant(variant), symbol));
        let Some(ScriptMember::Shared { function, bound }) = eq else {
            return Err(InteropError::str("variants have no function `eq`"));
        };
        let function = script_schema
            .functions
            .get(function)
            .ok_or(InteropError::str("a function of the schema is missing"))?;
        let mut equal = ScriptValue::Unit;
        function.callable.call(
            frame,
            &RuneArgs::new(Some(bound.arg()), std::slice::from_ref(other)),
            &mut equal,
        )?;
        Ok(matches!(equal, ScriptValue::Bool(true)))
    })
}

macro_rules! operators {
    ($module:expr, $(($protocol:ident, $operator:ident)),* $(,)?) => {
        $(
            $module.associated_function(
                &Protocol::$protocol,
                |this: &RuneRef, other: Value| {
                    binary(ScriptOperatorNames::$operator, this, &other)
                },
            )?;
        )*
    };
}

/// Interns the names, which are leaked as Rune needs them to live forever, and only once.
pub fn intern(name: &str) -> &'static str {
    use std::sync::{Mutex, OnceLock};
    static NAMES: OnceLock<Mutex<std::collections::HashSet<&'static str>>> = OnceLock::new();
    let mut names = NAMES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(interned) = names.get(name) {
        return interned;
    }
    let leaked: &'static str = Box::leak(name.to_owned().into_boxed_str());
    names.insert(leaked);
    leaked
}

/// Registers the types and everything their members can be called, see the module documentation.
pub fn register_types(
    module: &mut Module,
    names: &BTreeSet<&'static str>,
) -> Result<(), ContextError> {
    module.ty::<RuneRef>()?;
    module.ty::<RuneType>()?;
    module.ty::<RuneVariant>()?;
    module.ty::<RuneNamespace>()?;
    module.ty::<RuneFunction>()?;
    module.ty::<RuneIter>()?;

    // `v["name"]` works for any name
    module.associated_function(&Protocol::INDEX_GET, |this: &RuneRef, key: Value| {
        vm(ref_member_of(this, &key))
    })?;
    module.associated_function(
        &Protocol::INDEX_SET,
        |this: &RuneRef, key: Value, value: Value| {
            vm(with_value(&key, &mut |key| {
                set_ref_member(this, key, &value)
            }))
        },
    )?;
    module.associated_function(&Protocol::INDEX_GET, |this: &RuneType, key: Value| {
        vm(name_of(&key, "types").and_then(|name| static_member(LookupOn::Type(this.0), &name)))
    })?;
    module.associated_function(&Protocol::INDEX_GET, |this: &RuneVariant, key: Value| {
        vm(name_of(&key, "variants")
            .and_then(|name| static_member(LookupOn::Variant(this.0), &name)))
    })?;
    module.associated_function(&Protocol::INDEX_GET, |this: &RuneNamespace, key: Value| {
        vm(name_of(&key, "namespaces").and_then(|name| namespace_member(this, &name)))
    })?;

    operators!(
        module,
        (ADD, Addition),
        (SUB, Subtraction),
        (MUL, Multiplication),
        (DIV, Division),
        (REM, Remainder),
    );

    module.associated_function(&Protocol::PARTIAL_EQ, |this: &RuneRef, other: Value| {
        vm(same_reference(this, &other))
    })?;
    module.associated_function(&Protocol::PARTIAL_EQ, |this: &RuneType, other: Value| {
        other
            .borrow_ref::<RuneType>()
            .map(|other| other.0 == this.0)
            .unwrap_or(false)
    })?;
    module.associated_function(
        &Protocol::PARTIAL_EQ,
        |this: &RuneNamespace, other: Value| {
            other
                .borrow_ref::<RuneNamespace>()
                .map(|other| Arc::ptr_eq(&other.0, &this.0))
                .unwrap_or(false)
        },
    )?;
    module.associated_function(&Protocol::PARTIAL_EQ, |this: &RuneVariant, other: Value| {
        vm(variant_eq(this.0, &other))
    })?;
    module.associated_function(
        &Protocol::PARTIAL_CMP,
        |this: &RuneRef, other: Value| -> VmResult<Option<Ordering>> {
            vm((|| {
                if same_reference(this, &other)? {
                    return Ok(Some(Ordering::Equal));
                }
                if compare(ScriptOperatorNames::LessThanComparison, &this.0, &other)? {
                    return Ok(Some(Ordering::Less));
                }
                // greater, when the other is a reference which is less than this one
                match other.borrow_ref::<RuneRef>() {
                    Ok(other) => {
                        let this_value = new_value(this.clone())?;
                        Ok(compare(
                            ScriptOperatorNames::LessThanComparison,
                            &other.0,
                            &this_value,
                        )?
                        .then_some(Ordering::Greater))
                    }
                    Err(_) => Ok(None),
                }
            })())
        },
    )?;

    module.associated_function(&Protocol::INTO_ITER, |this: &RuneRef| {
        vm(with_frame(|frame, script_schema| {
            let mut iter = ScriptValue::Unit;
            call_value_function(frame, script_schema, &this.0, "iter", None, &mut iter)?;
            match iter {
                ScriptValue::Function(function) => Ok(RuneIter(function)),
                _ => Err(InteropError::str("iterating returned no function")),
            }
        }))
    })?;
    module.associated_function(&Protocol::NEXT, |this: &mut RuneIter| {
        // the iterator returns nothing once it's done
        vm(with_frame(|frame, _| {
            let mut sink = RuneSink::new();
            this.0.call(frame, &RuneArgs::new(None, &[]), &mut sink)?;
            let value = sink.into_value()?;
            Ok((value.type_hash() != <() as rune::TypeHash>::HASH).then_some(value))
        }))
    })?;

    for (protocol, name) in [
        (&Protocol::DISPLAY_FMT, "display"),
        (&Protocol::DEBUG_FMT, "debug"),
    ] {
        module.associated_function(protocol, move |this: &RuneRef, f: &mut Formatter| {
            let text = rune::vm_try!(vm(with_frame(|frame, script_schema| {
                let mut text = ScriptValue::Unit;
                call_value_function(frame, script_schema, &this.0, name, None, &mut text)?;
                match text {
                    ScriptValue::String(text) => Ok(text),
                    _ => Err(InteropError::string(format!("`{name}` returned no string"))),
                }
            })));
            rune::vm_write!(f, "{}", text)
        })?;
    }

    // functions of BMS are called with `f.call(..)`
    module
        .raw_function(
            "call",
            call_raw(|values: &[Value]| {
                let (function, rest) = values
                    .split_first()
                    .ok_or(InteropError::str("a method needs a receiver"))?;
                let function = function
                    .borrow_ref::<RuneFunction>()
                    .map_err(crate::error::IntoInteropError::to_bms_error)?;
                function.0.call_values(rest)
            }),
        )
        .build_associated::<RuneFunction>()?;

    // `v.0` and `v.0 += x`, the same as `v[0]`, Rune has no protocol for `v.0 = x`
    for index in 0..TUPLE_FIELDS {
        let key = index as i64;
        module.index_function(&Protocol::GET, index, move |this: &RuneRef| {
            vm(ref_member(this, Arg::Integer(key)))
        })?;
        for (protocol, operator) in COMPOUND_ASSIGNMENTS {
            module.index_function(protocol, index, move |this: &RuneRef, value: Value| {
                vm(assign_member(operator, this, Arg::Integer(key), &value))
            })?;
        }
    }

    for &name in names {
        // `v.name(..)`
        let sink = sink_for(name);
        for container in [
            Container::Ref,
            Container::Type,
            Container::Variant,
            Container::Namespace,
        ] {
            let builder = module.raw_function(
                name,
                call_raw(move |values: &[Value]| call_member(name, values, sink)),
            );
            match container {
                Container::Ref => builder.build_associated::<RuneRef>()?,
                Container::Type => builder.build_associated::<RuneType>()?,
                Container::Variant => builder.build_associated::<RuneVariant>()?,
                Container::Namespace => builder.build_associated::<RuneNamespace>()?,
            };
        }

        // `v.name` and `v.name = x`
        module.field_function(&Protocol::GET, name, move |this: &RuneRef| {
            vm(ref_member(this, Arg::Str(name)))
        })?;
        module.field_function(&Protocol::SET, name, move |this: &RuneRef, value: Value| {
            vm(set_ref_member(this, Arg::Str(name), &value))
        })?;
        // `v.name += x` etc.
        for (protocol, operator) in COMPOUND_ASSIGNMENTS {
            module.field_function(protocol, name, move |this: &RuneRef, value: Value| {
                vm(assign_member(operator, this, Arg::Str(name), &value))
            })?;
        }
        module.field_function(&Protocol::GET, name, move |this: &RuneType| {
            vm(static_member(LookupOn::Type(this.0), name))
        })?;
        module.field_function(&Protocol::GET, name, move |this: &RuneVariant| {
            vm(static_member(LookupOn::Variant(this.0), name))
        })?;
        module.field_function(&Protocol::GET, name, move |this: &RuneNamespace| {
            vm(namespace_member(this, name))
        })?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Container {
    Ref,
    Type,
    Variant,
    Namespace,
}
