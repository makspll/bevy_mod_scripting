//! Typed calls: the fast path next to [`ScriptValue`] conversions.
//!
//! Every function reads its arguments from an [`ArgSource`] and writes its result to a [`ReturnSink`] (see
//! [`DynamicScriptFunction::call_with`]), both implemented by each language over its own values, so scalars never become
//! [`ScriptValue`]s. Other arguments are converted the usual way ([`FromScript::from_arg`](crate::FromScript::from_arg)'s
//! default). Rust callers use [`ScriptValueArgs`] and [`ScriptValueReturn`] (see [`DynamicScriptFunction::call`]).

use std::{any::TypeId, ffi::c_void};

#[cfg(doc)]
use crate::DynamicScriptFunction;
use crate::{InteropError, ScriptValue};

/// The arguments of a typed call, implemented by each language over its own values.
///
/// # Safety
/// The scalar accessors only return values the argument really holds; implementations rely on nothing else.
pub unsafe trait ArgSource {
    /// The number of arguments.
    fn len(&self) -> usize;
    /// Whether there are no arguments.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// The argument as a number, if it is one.
    fn number(&self, i: usize) -> Option<f64>;
    /// The argument as an integer, if it is one.
    fn integer(&self, i: usize) -> Option<i64>;
    /// The argument as a boolean, if it is one.
    fn boolean(&self, i: usize) -> Option<bool>;
    /// The argument converted to a [`ScriptValue`], the slow path.
    fn script_value(&self, i: usize) -> Result<ScriptValue, InteropError>;
}

/// Where the result of a typed call goes, implemented by each language.
///
/// # Safety
/// Implementations keep exactly the value they're given.
pub unsafe trait ReturnSink {
    /// Returns nothing.
    fn unit(&mut self);
    /// Returns a number.
    fn number(&mut self, n: f64);
    /// Returns an integer.
    fn integer(&mut self, i: i64);
    /// Returns a boolean.
    fn boolean(&mut self, b: bool);
    /// Returns any value, the slow path.
    fn script_value(&mut self, value: ScriptValue) -> Result<(), InteropError>;
}

/// What every function runs, see [`DynamicScriptFunction::call_with`].
pub type NativeThunk = dyn Fn(crate::FunctionCallContext, &dyn ArgSource, &mut dyn ReturnSink) -> Result<(), InteropError>
    + Send
    + Sync;

/// [`NativeThunk`] of a [`crate::DynamicScriptFunctionMut`].
pub type NativeThunkMut = dyn FnMut(
        crate::FunctionCallContext,
        &dyn ArgSource,
        &mut dyn ReturnSink,
    ) -> Result<(), InteropError>
    + Send
    + Sync;

/// What a [`CThunk`] takes for an argument or writes for its result: a pointer to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CType {
    /// A value of this type.
    Of(TypeId),
    /// A value of this type the function changes in place, i.e. for [`crate::M`]. Points to nothing else any argument
    /// points to.
    Mut(TypeId),
    /// A [`CEither`] pointing to a value of the left type or the right one, i.e. for [`crate::Union`].
    Either(TypeId, TypeId),
    /// A value of this type, or nothing: the call returns [`C_NIL`].
    Optional(TypeId),
    /// No value.
    Nothing,
}

/// A [`CType::Either`] argument.
#[repr(C)]
pub struct CEither {
    /// Non-zero if `value` is of the right type.
    pub right: u32,
    /// The value.
    pub value: *const c_void,
}

/// The result was written.
pub const C_DONE: i32 = 0;
/// The result is nothing ([`CType::Optional`]).
pub const C_NIL: i32 = 1;
/// The function failed or panicked: call it the usual way to get its error.
pub const C_FAILED: i32 = 2;

/// A function as a C function, so a language's JIT can call it without its usual call machinery (i.e. LuaJIT's FFI):
/// made for every function whose arguments and result have a [`CType`] (see
/// [`FromScript::c_argument`](crate::FromScript::c_argument)), but for functions taking a
/// [`FunctionCallContext`](crate::FunctionCallContext) or capturing state.
#[derive(Clone, Debug)]
pub struct CThunk {
    /// Calls the function with pointers to its arguments, writing its result to `out`. Returns [`C_DONE`], [`C_NIL`] or
    /// [`C_FAILED`].
    ///
    /// # Safety
    /// `args` holds a pointer per argument to a value of its [`CType`] (`Of` types are `Copy`, i.e. have an overlay), `out`
    /// points to room for a value of the result's.
    pub call: unsafe extern "C" fn(args: *const *const c_void, out: *mut c_void) -> i32,
    /// The arguments' types.
    pub arguments: Vec<CType>,
    /// The result's type.
    pub result: CType,
}

/// Arguments given as [`ScriptValue`]s, i.e. by Rust callers, see [`DynamicScriptFunction::call`].
///
/// Each argument is converted to a [`ScriptValue`] at most once ([`FromScript::from_arg`](crate::FromScript::from_arg)), so
/// [`ArgSource::script_value`] moves it out instead of cloning it.
pub struct ScriptValueArgs(Vec<std::cell::Cell<ScriptValue>>);

impl ScriptValueArgs {
    /// The arguments, in order.
    pub fn new(args: impl IntoIterator<Item = ScriptValue>) -> Self {
        Self(args.into_iter().map(std::cell::Cell::new).collect())
    }

    /// Runs `f` with argument `i`, if there is one.
    fn with<O>(&self, i: usize, f: impl FnOnce(&ScriptValue) -> Option<O>) -> Option<O> {
        let cell = self.0.get(i)?;
        let value = cell.take();
        let out = f(&value);
        cell.set(value);
        out
    }
}

/// The argument as a number, see [`ArgSource::number`].
fn number_of(value: &ScriptValue) -> Option<f64> {
    match value {
        ScriptValue::Float(f) => Some(*f),
        ScriptValue::Integer(i) => Some(*i as f64),
        _ => None,
    }
}

// Safety: scalars are read from the values themselves
unsafe impl ArgSource for ScriptValueArgs {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn number(&self, i: usize) -> Option<f64> {
        self.with(i, number_of)
    }
    fn integer(&self, i: usize) -> Option<i64> {
        self.with(i, |v| match v {
            ScriptValue::Integer(i) => Some(*i),
            _ => None,
        })
    }
    fn boolean(&self, i: usize) -> Option<bool> {
        self.with(i, |v| match v {
            ScriptValue::Bool(b) => Some(*b),
            _ => None,
        })
    }
    fn script_value(&self, i: usize) -> Result<ScriptValue, InteropError> {
        Ok(self.0.get(i).map(std::cell::Cell::take).unwrap_or_default())
    }
}

/// The arguments of a curried function, see [`DynamicScriptFunction::curry`]: `first`, then `rest`.
pub(crate) struct CurriedArgs<'a> {
    first: &'a ScriptValue,
    rest: &'a dyn ArgSource,
}

impl<'a> CurriedArgs<'a> {
    pub(crate) fn new(first: &'a ScriptValue, rest: &'a dyn ArgSource) -> Self {
        Self { first, rest }
    }
}

// Safety: scalars come from `first` or `rest`, an `ArgSource`
unsafe impl ArgSource for CurriedArgs<'_> {
    fn len(&self) -> usize {
        self.rest.len() + 1
    }
    fn number(&self, i: usize) -> Option<f64> {
        match i {
            0 => number_of(self.first),
            i => self.rest.number(i - 1),
        }
    }
    fn integer(&self, i: usize) -> Option<i64> {
        match (i, self.first) {
            (0, ScriptValue::Integer(i)) => Some(*i),
            (0, _) => None,
            (i, _) => self.rest.integer(i - 1),
        }
    }
    fn boolean(&self, i: usize) -> Option<bool> {
        match (i, self.first) {
            (0, ScriptValue::Bool(b)) => Some(*b),
            (0, _) => None,
            (i, _) => self.rest.boolean(i - 1),
        }
    }
    fn script_value(&self, i: usize) -> Result<ScriptValue, InteropError> {
        match i {
            0 => Ok(self.first.clone()),
            i => self.rest.script_value(i - 1),
        }
    }
}

/// Takes the result as a [`ScriptValue`], i.e. for Rust callers, see [`DynamicScriptFunction::call`].
#[derive(Default)]
pub struct ScriptValueReturn(ScriptValue);

impl ScriptValueReturn {
    /// The result, [`ScriptValue::Unit`] if there was none.
    pub fn into_value(self) -> ScriptValue {
        self.0
    }
}

// Safety: keeps exactly the value it's given
unsafe impl ReturnSink for ScriptValueReturn {
    fn unit(&mut self) {
        self.0 = ScriptValue::Unit;
    }
    fn number(&mut self, n: f64) {
        self.0 = ScriptValue::Float(n);
    }
    fn integer(&mut self, i: i64) {
        self.0 = ScriptValue::Integer(i);
    }
    fn boolean(&mut self, b: bool) {
        self.0 = ScriptValue::Bool(b);
    }
    fn script_value(&mut self, value: ScriptValue) -> Result<(), InteropError> {
        self.0 = value;
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use bevy_ecs::world::World;
    use bevy_mod_scripting_asset::Language;
    use bevy_mod_scripting_world::WorldAccessGuard;

    use super::*;
    use crate::{CurrentScriptAttachment, FunctionCallContext, ScriptFunction, WorldExtensions};

    /// Numbers only, the way a language passes them without making `ScriptValue`s
    struct Numbers<'a>(&'a [f64]);

    // Safety: numbers are the values themselves
    unsafe impl ArgSource for Numbers<'_> {
        fn len(&self) -> usize {
            self.0.len()
        }
        fn number(&self, i: usize) -> Option<f64> {
            self.0.get(i).copied()
        }
        fn integer(&self, _: usize) -> Option<i64> {
            None
        }
        fn boolean(&self, _: usize) -> Option<bool> {
            None
        }
        fn script_value(&self, _: usize) -> Result<ScriptValue, InteropError> {
            panic!("numbers are read without converting them")
        }
    }

    /// Records how the result was returned
    #[derive(Default)]
    struct Recorded(Option<f64>, bool);

    // Safety: keeps exactly the value it's given
    unsafe impl ReturnSink for Recorded {
        fn unit(&mut self) {}
        fn number(&mut self, n: f64) {
            self.0 = Some(n);
        }
        fn integer(&mut self, _: i64) {}
        fn boolean(&mut self, _: bool) {}
        fn script_value(&mut self, _: ScriptValue) -> Result<(), InteropError> {
            self.1 = true;
            Ok(())
        }
    }

    #[test]
    fn typed_calls_pass_numbers_without_script_values() {
        let mut world = World::default();
        let cache = WorldAccessGuard::setup_cache(&world, CurrentScriptAttachment::empty());
        WorldAccessGuard::with_static_guard(&mut world, cache, |_| {
            let add = (|a: f32, b: f32| a + b).into_dynamic_script_function();
            let mut ret = Recorded::default();
            add.call_with(
                &Numbers(&[1.5, 2.0]),
                &mut ret,
                FunctionCallContext::new(Language::Lua),
            )
            .unwrap();
            assert_eq!((ret.0, ret.1), (Some(3.5), false));
        });
    }
}
