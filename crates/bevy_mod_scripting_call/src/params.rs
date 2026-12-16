//! Parameters of typed functions: one argument each, or the [`Rest`] of them.

use crate::{Args, CallError, Frame, FromArg, ScriptTypeDescriptor};
use bevy_mod_scripting_schema::Schema;
use bevy_mod_scripting_world::CallScope;

/// A parameter of a typed function: one argument, or the [`Rest`] of them.
///
/// A parameter may borrow from the world (i.e. a reference to a component): its [`Self::Item`] then lives as long as
/// the call's [`CallScope`], whose claims are released when the call returns.
pub trait CallParam {
    /// What the function receives, borrowing from the call scope for `'s`
    type Item<'s>;

    /// What the parameter needs from the schema, resolved once when the registry is frozen.
    type Resolved: Copy + Send + Sync + 'static;

    /// Resolves [`Self::Resolved`].
    fn resolve(schema: &Schema) -> Result<Self::Resolved, CallError>;

    /// Reads the parameter from `args` at `position`, moving `position` past what it read. `expected` is the
    /// function's parameter count, for errors. `scope` is given when the frame has a world.
    fn from_args<'s>(
        args: &dyn Args,
        position: &mut usize,
        expected: usize,
        resolved: Self::Resolved,
        frame: &Frame<'_>,
        scope: Option<&'s CallScope<'_>>,
    ) -> Result<Self::Item<'s>, CallError>;

    /// How scripts pass the parameter.
    fn script_type() -> ScriptTypeDescriptor;
}

/// One argument. Missing, it takes [`FromArg::missing`] (`None` for options).
impl<T: FromArg> CallParam for T {
    type Item<'s> = T;
    type Resolved = T::Resolved;

    fn resolve(schema: &Schema) -> Result<Self::Resolved, CallError> {
        <T as FromArg>::resolve(schema)
    }

    fn from_args(
        args: &dyn Args,
        position: &mut usize,
        expected: usize,
        resolved: Self::Resolved,
        frame: &Frame<'_>,
        _: Option<&CallScope<'_>>,
    ) -> Result<T, CallError> {
        let index = *position;
        *position += 1;
        let received = args.len();
        if index < received {
            args.get::<T>(index, resolved, frame)
                .map_err(|error| CallError::Argument {
                    position: index,
                    error: Box::new(error),
                })
        } else {
            T::missing().ok_or(CallError::ArgumentCount { expected, received })
        }
    }

    fn script_type() -> ScriptTypeDescriptor {
        <T as FromArg>::script_type()
    }
}

/// The remaining arguments, each converted to `T`. Only valid as the last parameter.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rest<T>(pub Vec<T>);

impl<T: FromArg> CallParam for Rest<T> {
    type Item<'s> = Rest<T>;
    type Resolved = T::Resolved;

    fn resolve(schema: &Schema) -> Result<Self::Resolved, CallError> {
        <T as FromArg>::resolve(schema)
    }

    fn from_args(
        args: &dyn Args,
        position: &mut usize,
        _: usize,
        resolved: Self::Resolved,
        frame: &Frame<'_>,
        _: Option<&CallScope<'_>>,
    ) -> Result<Self, CallError> {
        let start = *position;
        *position = args.len().max(start);
        (start..*position)
            .map(|index| {
                args.get::<T>(index, resolved, frame)
                    .map_err(|error| CallError::Argument {
                        position: index,
                        error: Box::new(error),
                    })
            })
            .collect::<Result<_, _>>()
            .map(Rest)
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Rest(Box::new(<T as FromArg>::script_type()))
    }
}
