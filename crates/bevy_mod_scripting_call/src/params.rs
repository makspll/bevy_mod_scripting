//! Parameters of typed functions: one argument each, or the [`Rest`] of them.

use crate::{Args, CallError, Frame, FromArg, ScriptTypeDescriptor};

/// A parameter of a typed function: one argument, or the [`Rest`] of them.
pub trait CallParam: Sized {
    /// Reads the parameter from `args` at `position`, moving `position` past what it read. `expected` is the
    /// function's parameter count, for errors.
    fn from_args(
        args: &dyn Args,
        position: &mut usize,
        expected: usize,
        frame: &Frame<'_>,
    ) -> Result<Self, CallError>;

    /// How scripts pass the parameter.
    fn script_type() -> ScriptTypeDescriptor;
}

/// One argument. Missing, it takes [`FromArg::missing`] (`None` for options).
impl<T: FromArg> CallParam for T {
    fn from_args(
        args: &dyn Args,
        position: &mut usize,
        expected: usize,
        frame: &Frame<'_>,
    ) -> Result<Self, CallError> {
        let index = *position;
        *position += 1;
        let received = args.len();
        if index < received {
            args.get::<T>(index, frame)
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
    fn from_args(
        args: &dyn Args,
        position: &mut usize,
        _: usize,
        frame: &Frame<'_>,
    ) -> Result<Self, CallError> {
        let start = *position;
        *position = args.len().max(start);
        (start..*position)
            .map(|index| {
                args.get::<T>(index, frame)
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
