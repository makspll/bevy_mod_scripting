//! Implementations of the [`IntoScript`] trait for various types.

use super::{Union, V};
use crate::function::{DynamicScriptFunction, DynamicScriptFunctionMut};
use crate::native::{C_DONE, C_FAILED, C_NIL, CType, ReturnSink};
use crate::{ReflectReference, ScriptValue, VariadicTuple, error::InteropError};
use bevy_mod_scripting_world::WorldGuard;
use bevy_platform::collections::HashMap;
use bevy_reflect::Reflect;
use std::{
    any::TypeId,
    borrow::Cow,
    collections::VecDeque,
    ffi::{OsString, c_void},
    path::PathBuf,
};

/// Converts a value into a [`ScriptValue`].
pub trait IntoScript {
    /// Convert this value into a [`ScriptValue`].
    fn into_script(self, world: WorldGuard) -> Result<ScriptValue, InteropError>;

    /// Convert this value into a [`ScriptValue`], returning an error as a ScriptValue if an error occurs.
    fn into_script_inline_error(self, world: WorldGuard) -> ScriptValue
    where
        Self: Sized,
    {
        self.into_script(world).unwrap_or_else(ScriptValue::Error)
    }

    /// Returns this value from a typed call (see [`crate::native`]).
    ///
    /// The default converts it with [`Self::into_script`], types with a faster way (i.e. numbers) override it.
    fn into_ret(self, ret: &mut dyn ReturnSink, world: WorldGuard) -> Result<(), InteropError>
    where
        Self: Sized,
    {
        ret.script_value(self.into_script(world)?)
    }

    /// What a C call writes for this result (see [`crate::native::CThunk`]), `None` (the default) if it can't.
    fn c_result() -> Option<CType>
    where
        Self: Sized,
    {
        None
    }

    /// Writes this result of a C call to `out`, returning the call's status ([`C_DONE`] or [`C_NIL`]).
    ///
    /// # Safety
    /// `out` points to room for a value of [`Self::c_result`]'s type.
    unsafe fn into_c(self, _out: *mut c_void) -> i32
    where
        Self: Sized,
    {
        C_FAILED
    }
}

impl IntoScript for ScriptValue {
    fn into_script(self, _world: WorldGuard) -> Result<ScriptValue, InteropError> {
        Ok(self)
    }
}

#[profiling::all_functions]
impl IntoScript for () {
    fn into_script(self, _world: WorldGuard) -> Result<ScriptValue, InteropError> {
        Ok(ScriptValue::Unit)
    }

    fn into_ret(self, ret: &mut dyn ReturnSink, _world: WorldGuard) -> Result<(), InteropError> {
        ret.unit();
        Ok(())
    }

    fn c_result() -> Option<CType> {
        Some(CType::Nothing)
    }

    unsafe fn into_c(self, _out: *mut c_void) -> i32 {
        C_DONE
    }
}

#[profiling::all_functions]
impl IntoScript for DynamicScriptFunctionMut {
    fn into_script(self, _world: WorldGuard) -> Result<ScriptValue, InteropError> {
        Ok(ScriptValue::FunctionMut(self))
    }
}

#[profiling::all_functions]
impl IntoScript for DynamicScriptFunction {
    fn into_script(self, _world: WorldGuard) -> Result<ScriptValue, InteropError> {
        Ok(ScriptValue::Function(self))
    }
}

#[profiling::all_functions]
impl IntoScript for bool {
    fn into_script(self, _world: WorldGuard) -> Result<ScriptValue, InteropError> {
        Ok(ScriptValue::Bool(self))
    }

    fn into_ret(self, ret: &mut dyn ReturnSink, _world: WorldGuard) -> Result<(), InteropError> {
        ret.boolean(self);
        Ok(())
    }

    fn c_result() -> Option<CType> {
        Some(CType::Of(TypeId::of::<bool>()))
    }

    unsafe fn into_c(self, out: *mut c_void) -> i32 {
        // Safety: promised by the caller
        unsafe { out.cast::<bool>().write(self) };
        C_DONE
    }
}

macro_rules! impl_into_with_downcast {
    ($variant:tt as $cast:ty, $ret:ident [$($ty:ty),*]) => {
        $(
            #[profiling::all_functions]
            impl IntoScript for $ty {
                fn into_script(self, _world: WorldGuard) -> Result<ScriptValue, InteropError> {
                    Ok(ScriptValue::$variant(self as $cast))
                }

                fn into_ret(self, ret: &mut dyn ReturnSink, _world: WorldGuard) -> Result<(), InteropError> {
                    ret.$ret(self as $cast);
                    Ok(())
                }

                fn c_result() -> Option<CType> {
                    Some(CType::Of(TypeId::of::<$ty>()))
                }

                unsafe fn into_c(self, out: *mut c_void) -> i32 {
                    // Safety: promised by the caller
                    unsafe { out.cast::<$ty>().write(self) };
                    C_DONE
                }
            }
        )*
    }

}

impl_into_with_downcast!(Integer as i64, integer [i8, i16, i32, i64, i128, u8, u16, u32, u64, u128, usize, isize]);
impl_into_with_downcast!(Float as f64, number [f32, f64]);

macro_rules! impl_into_stringlike {
    ($id:ident,[ $(($ty:ty => $conversion:expr)),*]) => {
        $(
            #[profiling::all_functions]
            impl IntoScript for $ty {
                fn into_script(self, _world: WorldGuard) -> Result<ScriptValue, InteropError> {
                    let $id = self;
                    let converted: String = $conversion;
                    Ok(ScriptValue::String(converted.into()))
                }
            }
        )*
    }
}

impl_into_stringlike!(
    s,
    [
        (String => s),
        (char => s.to_string()),
        (PathBuf => s.to_string_lossy().to_string()),
        (OsString => s.into_string().map_err(|e| InteropError::unsupported_operation(None, Some(Box::new(e)), "Could not convert OsString to String".to_owned()))?)
    ]
);

#[profiling::all_functions]
impl IntoScript for &'static str {
    fn into_script(self, _world: WorldGuard) -> Result<ScriptValue, InteropError> {
        Ok(ScriptValue::String(Cow::Borrowed(self)))
    }
}

#[profiling::all_functions]
impl IntoScript for ReflectReference {
    fn into_script(self, _world: WorldGuard) -> Result<ScriptValue, InteropError> {
        Ok(ScriptValue::Reference(self))
    }
}

#[profiling::all_functions]
impl<T: Reflect> IntoScript for V<T> {
    fn into_script(self, _world: WorldGuard) -> Result<ScriptValue, InteropError> {
        // one heap allocation, holding the value and its reference counts
        Ok(ScriptValue::Reference(ReflectReference::new_allocated(
            self.0,
        )))
    }

    fn c_result() -> Option<CType> {
        Some(CType::Of(TypeId::of::<T>()))
    }

    unsafe fn into_c(self, out: *mut c_void) -> i32 {
        // Safety: promised by the caller
        unsafe { out.cast::<T>().write(self.0) };
        C_DONE
    }
}

#[profiling::all_functions]
impl<T: IntoScript> IntoScript for Option<T> {
    fn into_script(self, world: WorldGuard) -> Result<ScriptValue, InteropError> {
        match self {
            Some(val) => val.into_script(world),
            None => Ok(ScriptValue::Unit),
        }
    }

    fn into_ret(self, ret: &mut dyn ReturnSink, world: WorldGuard) -> Result<(), InteropError> {
        match self {
            Some(val) => val.into_ret(ret, world),
            None => {
                ret.unit();
                Ok(())
            }
        }
    }

    fn c_result() -> Option<CType> {
        match T::c_result()? {
            CType::Of(type_id) => Some(CType::Optional(type_id)),
            _ => None,
        }
    }

    unsafe fn into_c(self, out: *mut c_void) -> i32 {
        match self {
            // Safety: promised by the caller
            Some(val) => unsafe { val.into_c(out) },
            None => C_NIL,
        }
    }
}

#[profiling::all_functions]
impl<T: IntoScript> IntoScript for Vec<T> {
    fn into_script(self, world: WorldGuard) -> Result<ScriptValue, InteropError> {
        let mut values = VecDeque::with_capacity(self.len());
        for val in self {
            values.push_back(val.into_script(world.clone())?);
        }
        Ok(ScriptValue::List(values))
    }
}

#[profiling::all_functions]
impl<T: IntoScript> IntoScript for VecDeque<T> {
    fn into_script(self, world: WorldGuard) -> Result<ScriptValue, InteropError> {
        let mut values = VecDeque::with_capacity(self.len());
        for val in self {
            values.push_back(val.into_script(world.clone())?);
        }
        Ok(ScriptValue::List(values))
    }
}

#[profiling::all_functions]
impl<T: IntoScript, const N: usize> IntoScript for [T; N] {
    fn into_script(self, world: WorldGuard) -> Result<ScriptValue, InteropError> {
        let mut values = VecDeque::with_capacity(N);
        for val in self {
            values.push_back(val.into_script(world.clone())?);
        }
        Ok(ScriptValue::List(values))
    }
}

#[profiling::all_functions]
impl<T1: IntoScript, T2: IntoScript> IntoScript for Union<T1, T2> {
    fn into_script(self, world: WorldGuard) -> Result<ScriptValue, InteropError> {
        match self.into_left() {
            Ok(left) => left.into_script(world),
            Err(right) => right.into_script(world),
        }
    }

    fn into_ret(self, ret: &mut dyn ReturnSink, world: WorldGuard) -> Result<(), InteropError> {
        match self.into_left() {
            Ok(left) => left.into_ret(ret, world),
            Err(right) => right.into_ret(ret, world),
        }
    }
}

#[profiling::all_functions]
impl<V: IntoScript> IntoScript for HashMap<String, V> {
    fn into_script(self, world: WorldGuard) -> Result<ScriptValue, InteropError> {
        let mut map = HashMap::new();
        for (key, value) in self {
            map.insert(key, value.into_script(world.clone())?);
        }
        Ok(ScriptValue::Map(map))
    }
}

#[profiling::all_functions]
impl<V: IntoScript> IntoScript for std::collections::HashMap<String, V> {
    fn into_script(self, world: WorldGuard) -> Result<ScriptValue, InteropError> {
        let mut map = HashMap::new();
        for (key, value) in self {
            map.insert(key, value.into_script(world.clone())?);
        }
        Ok(ScriptValue::Map(map))
    }
}

#[profiling::all_functions]
impl IntoScript for InteropError {
    fn into_script(self, _world: WorldGuard) -> Result<ScriptValue, InteropError> {
        Ok(ScriptValue::Error(self))
    }
}

impl IntoScript for VariadicTuple {
    fn into_script(self, _world: WorldGuard) -> Result<ScriptValue, InteropError> {
        Ok(ScriptValue::Tuple(self))
    }
}

macro_rules! impl_into_script_tuple {
    ($( $ty:ident ),* ) => {
        #[allow(non_snake_case)]
        #[profiling::all_functions]
        impl<$($ty: IntoScript),*> IntoScript for ($($ty,)*) {
        fn into_script(self, world: WorldGuard) -> Result<ScriptValue, InteropError> {
            let ($($ty,)*) = self;
            Ok(ScriptValue::Tuple(crate::script_value::VariadicTuple(VecDeque::from_iter([$($ty.into_script(world.clone())?),*].into_iter()))))
        }
    }
}
}

variadics_please::all_tuples!(impl_into_script_tuple, 1, 14, T);
