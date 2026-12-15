//! Rust functions as [`Callable`]s: arguments read through [`FromArg`], the result written through [`IntoSink`].

use crate::{Args, CallError, Callable, Frame, FromArg, IntoSink, Sink};
use std::{marker::PhantomData, sync::Arc};

/// A Rust function scripts can call. `Marker` is its signature (`fn(A, B) -> R`), to tell the impls apart.
pub trait IntoCallable<Marker>: Send + Sync + 'static {
    /// The function as a [`Callable`].
    fn into_callable(self) -> Arc<dyn Callable>;
}

/// A typed function, called through the protocol.
struct TypedFunction<F, Marker> {
    function: F,
    marker: PhantomData<fn() -> Marker>,
}

/// Missing arguments take [`FromArg::missing`] (`None` for options), extra ones are ignored.
macro_rules! impl_typed_function {
    ($($param:ident),*) => {
        #[allow(non_snake_case, unused_variables, unused_mut, unused_assignments, dead_code)]
        impl<F, R, $($param),*> Callable for TypedFunction<F, fn($($param),*) -> R>
        where
            F: Fn($($param),*) -> R + Send + Sync + 'static,
            R: IntoSink + 'static,
            $($param: FromArg + 'static,)*
        {
            fn call(&self, frame: &Frame<'_>, args: &dyn Args, sink: &mut dyn Sink) -> Result<(), CallError> {
                const EXPECTED: usize = <[&str]>::len(&[$(stringify!($param)),*]);
                let received = args.len();
                let mut position = 0usize;
                $(
                    let $param = if position < received {
                        args.get::<$param>(position, frame).map_err(|error| CallError::Argument {
                            position,
                            error: Box::new(error),
                        })?
                    } else {
                        <$param as FromArg>::missing().ok_or(CallError::ArgumentCount {
                            expected: EXPECTED,
                            received,
                        })?
                    };
                    position += 1;
                )*
                (self.function)($($param),*).into_sink(sink, frame)
            }
        }

        impl<F, R, $($param),*> IntoCallable<fn($($param),*) -> R> for F
        where
            F: Fn($($param),*) -> R + Send + Sync + 'static,
            R: IntoSink + 'static,
            $($param: FromArg + 'static,)*
        {
            fn into_callable(self) -> Arc<dyn Callable> {
                Arc::new(TypedFunction::<F, fn($($param),*) -> R> {
                    function: self,
                    marker: PhantomData,
                })
            }
        }
    };
}

variadics_please::all_tuples!(impl_typed_function, 0, 13, T);
