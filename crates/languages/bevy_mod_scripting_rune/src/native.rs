//! Typed calls in Rune, see [`bevy_mod_scripting_bindings::native`].
//!
//! Numbers, integers and booleans are read from the Rune values as they are, everything else is converted to a
//! [`ScriptValue`].
#![allow(unsafe_code)]

use bevy_mod_scripting_bindings::{
    DynamicScriptFunction, InteropError, ScriptValue,
    native::{ArgSource, ReturnSink},
};
use rune::{TypeHash, runtime::Value};

use crate::{
    error::IntoInteropError,
    value::{RUNE_CALLER_CONTEXT, from_rune, to_rune},
};

/// An argument of a typed call: a value on the stack, or the receiver of a protocol, which Rune gives borrowed.
pub(crate) enum RuneArg<'a> {
    Value(&'a Value),
    Ref(&'a crate::types::RuneRef),
}

/// The arguments of a typed call.
struct RuneArgs<'a> {
    args: &'a [RuneArg<'a>],
}

impl RuneArgs<'_> {
    fn value(&self, i: usize) -> Option<&Value> {
        match self.args.get(i)? {
            RuneArg::Value(value) => Some(value),
            RuneArg::Ref(_) => None,
        }
    }
}

// Safety: scalars are read from the values as they are
unsafe impl ArgSource for RuneArgs<'_> {
    fn len(&self) -> usize {
        self.args.len()
    }

    fn number(&self, i: usize) -> Option<f64> {
        let value = self.value(i)?;
        (value.type_hash() == <f64 as TypeHash>::HASH)
            .then(|| rune::from_value::<f64>(value.clone()).ok())
            .flatten()
    }

    fn integer(&self, i: usize) -> Option<i64> {
        let value = self.value(i)?;
        let hash = value.type_hash();
        if hash == <i64 as TypeHash>::HASH {
            return rune::from_value::<i64>(value.clone()).ok();
        }
        if hash == <u64 as TypeHash>::HASH {
            // above `i64::MAX` it's not an integer here, the slow path converts it
            return rune::from_value::<u64>(value.clone())
                .ok()
                .and_then(|u| i64::try_from(u).ok());
        }
        None
    }

    fn boolean(&self, i: usize) -> Option<bool> {
        let value = self.value(i)?;
        (value.type_hash() == <bool as TypeHash>::HASH)
            .then(|| rune::from_value::<bool>(value.clone()).ok())
            .flatten()
    }

    fn script_value(&self, i: usize) -> Result<ScriptValue, InteropError> {
        match self.args.get(i) {
            Some(RuneArg::Value(value)) => from_rune(value),
            Some(RuneArg::Ref(reference)) => Ok(ScriptValue::Reference(reference.0.clone())),
            None => Ok(ScriptValue::Unit),
        }
    }
}

/// The result of a typed call.
struct RuneReturn {
    value: Option<Result<Value, InteropError>>,
    /// How a [`ScriptValue`] result is converted, see [`crate::types::converter`]
    convert: fn(ScriptValue) -> Result<Value, InteropError>,
}

impl RuneReturn {
    fn set(&mut self, value: Result<Value, InteropError>) {
        self.value = Some(value);
    }

    fn finish(self) -> Result<Value, InteropError> {
        match self.value {
            Some(value) => value,
            None => to_rune(ScriptValue::Unit),
        }
    }
}

// Safety: keeps exactly the value it's given
unsafe impl ReturnSink for RuneReturn {
    fn unit(&mut self) {}

    fn number(&mut self, n: f64) {
        self.set(rune::to_value(n).map_err(IntoInteropError::to_bms_error));
    }

    fn integer(&mut self, i: i64) {
        self.set(rune::to_value(i).map_err(IntoInteropError::to_bms_error));
    }

    fn boolean(&mut self, b: bool) {
        self.set(rune::to_value(b).map_err(IntoInteropError::to_bms_error));
    }

    fn script_value(&mut self, value: ScriptValue) -> Result<(), InteropError> {
        self.set((self.convert)(value));
        Ok(())
    }
}

/// Calls `function` with the arguments as they are.
pub(crate) fn call(
    function: &DynamicScriptFunction,
    args: &[RuneArg],
) -> Result<Value, InteropError> {
    call_with(
        |args, ret| function.call_with(args, ret, RUNE_CALLER_CONTEXT),
        args,
        to_rune,
    )
}

/// Runs `call` with the arguments as they are, a [`ScriptValue`] result is converted with `convert`.
pub(crate) fn call_with(
    call: impl FnOnce(&dyn ArgSource, &mut dyn ReturnSink) -> Result<(), InteropError>,
    args: &[RuneArg],
    convert: fn(ScriptValue) -> Result<Value, InteropError>,
) -> Result<Value, InteropError> {
    let mut ret = RuneReturn {
        value: None,
        convert,
    };
    call(&RuneArgs { args }, &mut ret)?;
    ret.finish()
}
