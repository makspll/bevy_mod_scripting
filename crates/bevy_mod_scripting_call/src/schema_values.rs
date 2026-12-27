//! Types and variants as values (`Vec3`, `Shape.Rect`): primitives of the schema, passed as their indices, and the
//! functions bound to them (`Vec3.new{..}` is `new(Vec3, {..})`).

use crate::{
    Arg, ArgVisitor, Args, Callable, Frame, FromArg, InteropError, IntoSink, ScriptTypeDescriptor,
    Sink,
};
use bevy_mod_scripting_schema::TypeIndex;

/// A variant of an enum, as scripts pass it: `Shape.Rect`, or what `v:variant()` returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EnumVariantRef {
    /// The enum
    pub type_index: TypeIndex,
    /// The variant's index in the enum
    pub variant_index: u32,
}

/// A type itself (`Vec3`).
impl FromArg for TypeIndex {
    crate::nothing_to_resolve!();

    unsafe fn from_arg(arg: Arg<'_>, _: (), _: &Frame<'_>) -> Result<Self, InteropError> {
        match arg {
            Arg::Type(type_index) => Ok(type_index),
            arg => Err(InteropError::mismatch::<TypeIndex>(arg.kind())),
        }
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Type
    }
}

impl IntoSink for TypeIndex {
    crate::nothing_to_resolve!();

    unsafe fn into_sink(
        self,
        _: (),
        sink: &mut dyn Sink,
        _: &Frame<'_>,
    ) -> Result<(), InteropError> {
        sink.type_index(self);
        Ok(())
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Type
    }
}

impl FromArg for EnumVariantRef {
    crate::nothing_to_resolve!();

    unsafe fn from_arg(arg: Arg<'_>, _: (), _: &Frame<'_>) -> Result<Self, InteropError> {
        match arg {
            Arg::Variant(type_index, variant_index) => Ok(EnumVariantRef {
                type_index,
                variant_index,
            }),
            arg => Err(InteropError::mismatch::<EnumVariantRef>(arg.kind())),
        }
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Variant(None)
    }
}

impl IntoSink for EnumVariantRef {
    crate::nothing_to_resolve!();

    unsafe fn into_sink(
        self,
        _: (),
        sink: &mut dyn Sink,
        _: &Frame<'_>,
    ) -> Result<(), InteropError> {
        sink.variant(self.type_index, self.variant_index);
        Ok(())
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Variant(None)
    }
}

/// What a shared function is bound to, passed as its first argument: the type in `Vec3.new{..}`, the variant in
/// `Shape.Rect.new{..}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Bound {
    /// A type, passed as [`Arg::Type`]
    Type(TypeIndex),
    /// A variant, passed as [`Arg::Variant`]
    Variant(EnumVariantRef),
}

impl Bound {
    /// The argument it's passed as.
    pub fn arg(self) -> Arg<'static> {
        match self {
            Bound::Type(type_index) => Arg::Type(type_index),
            Bound::Variant(variant) => Arg::Variant(variant.type_index, variant.variant_index),
        }
    }
}

/// The arguments of a bound call: `first`, then the script's, which aren't copied.
struct BoundArgs<'a> {
    first: Arg<'static>,
    rest: &'a dyn Args,
}

impl Args for BoundArgs<'_> {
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

/// Calls `function` with `bound` before `args`: `Vec3.new{..}` is `new(Vec3, {..})`. Nothing is allocated.
pub fn call_bound(
    function: &dyn Callable,
    frame: &Frame<'_>,
    bound: Bound,
    args: &dyn Args,
    sink: &mut dyn Sink,
) -> Result<(), InteropError> {
    function.call(
        frame,
        &BoundArgs {
            first: bound.arg(),
            rest: args,
        },
        sink,
    )
}
