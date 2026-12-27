//! Values converted as another type, which only change how scripts see them, see [`Documented`].

use std::{marker::PhantomData, ops::Deref};

use bevy_mod_scripting_call::{
    Arg, Frame, FromArg, InteropError, IntoSink, ScriptTypeDescriptor, Sink,
};
use bevy_mod_scripting_schema::Schema;

/// A value converted exactly as `R`, documented as `D` says: [`TypeOf`](crate::TypeOf), [`ValueOf`](crate::ValueOf),
/// [`FunctionOf`](crate::FunctionOf), [`BoundFields`](crate::BoundFields) and [`BoundValue`](crate::BoundValue) are
/// all one of these:
///
/// ```rust,ignore
/// /// A reference to one of a few shapes, documented as `Cuboid | Sphere`
/// pub enum Shapes {}
/// impl DescribeArg for Shapes {
///     fn script_type(_reference: ScriptTypeDescriptor) -> ScriptTypeDescriptor { /* the union */ }
/// }
/// fn mesh(shape: Documented<ReflectReference, Shapes>) -> ...
/// ```
pub struct Documented<R, D>(pub R, PhantomData<fn() -> D>);

/// How a [`Documented`] value scripts pass is described, given how `R` is.
pub trait DescribeArg {
    /// The description of the value, `inner` being the one of `R`.
    fn script_type(inner: ScriptTypeDescriptor) -> ScriptTypeDescriptor;
}

/// How a [`Documented`] value returned to scripts is described, given how `R` is.
pub trait DescribeReturn {
    /// The description of the value, `inner` being the one of `R`.
    fn script_type(inner: ScriptTypeDescriptor) -> ScriptTypeDescriptor;
}

impl<R, D> Documented<R, D> {
    /// Wrap the value.
    pub fn new(inner: R) -> Self {
        Documented(inner, PhantomData)
    }

    /// Unwrap the value.
    pub fn into_inner(self) -> R {
        self.0
    }
}

impl<R, D> Deref for Documented<R, D> {
    type Target = R;

    fn deref(&self) -> &R {
        &self.0
    }
}

impl<R: Clone, D> Clone for Documented<R, D> {
    fn clone(&self) -> Self {
        Documented::new(self.0.clone())
    }
}

impl<R: FromArg, D: DescribeArg> FromArg for Documented<R, D> {
    type Resolved = R::Resolved;

    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, InteropError> {
        // SAFETY: the caller's guarantee
        unsafe { R::resolve(schema) }
    }

    unsafe fn from_arg(
        arg: Arg<'_>,
        resolved: Self::Resolved,
        frame: &Frame<'_>,
    ) -> Result<Self, InteropError> {
        // SAFETY: the caller's guarantee
        unsafe { R::from_arg(arg, resolved, frame) }.map(Documented::new)
    }

    fn missing() -> Option<Self> {
        R::missing().map(Documented::new)
    }

    fn script_type() -> ScriptTypeDescriptor {
        D::script_type(R::script_type())
    }
}

impl<R: IntoSink, D: DescribeReturn> IntoSink for Documented<R, D> {
    type Resolved = R::Resolved;

    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, InteropError> {
        // SAFETY: the caller's guarantee
        unsafe { R::resolve(schema) }
    }

    unsafe fn into_sink(
        self,
        resolved: Self::Resolved,
        sink: &mut dyn Sink,
        frame: &Frame<'_>,
    ) -> Result<(), InteropError> {
        // SAFETY: the caller's guarantee
        unsafe { self.0.into_sink(resolved, sink, frame) }
    }

    fn script_type() -> ScriptTypeDescriptor {
        D::script_type(<R as IntoSink>::script_type())
    }
}
