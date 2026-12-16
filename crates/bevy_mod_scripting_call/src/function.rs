//! Rust functions as [`Callable`]s: parameters read through [`CallParam`], the result written through [`IntoSink`].
//!
//! A function may take the [`Frame`] first (`|frame: &Frame, entity: u64| ..`), and [`crate::Rest`] last for any
//! number of trailing arguments.

use crate::{Args, CallError, CallParam, Callable, Frame, IntoSink, Param, Signature, Sink};
use std::{marker::PhantomData, sync::Arc};

/// A Rust function scripts can call. `Marker` is its signature (`fn(A, B) -> R`), to tell the impls apart.
pub trait IntoCallable<Marker>: Send + Sync + 'static {
    /// The function as a [`Callable`].
    fn into_callable(self) -> Arc<dyn Callable>;

    /// The function's signature, as scripts see it.
    fn signature() -> Signature
    where
        Self: Sized;
}

/// A typed function, called through the protocol.
struct TypedFunction<F, Marker> {
    function: F,
    marker: PhantomData<fn() -> Marker>,
}

/// Extra arguments are ignored. Each arity has two impls: without and with a leading `&Frame`.
macro_rules! impl_typed_function {
    ($($param:ident),*) => {
        impl_typed_function!(@impl [] [] $($param),*);
        impl_typed_function!(@impl [frame] [&Frame<'_>,] $($param),*);
    };

    (@impl [$($frame:ident)?] [$($frame_type:ty,)?] $($param:ident),*) => {
        #[allow(non_snake_case, unused_variables, unused_mut, dead_code)]
        impl<F, R, $($param),*> Callable for TypedFunction<F, fn($($frame_type,)? $($param),*) -> R>
        where
            F: Fn($($frame_type,)? $($param),*) -> R + Send + Sync + 'static,
            R: IntoSink + 'static,
            $($param: CallParam + 'static,)*
        {
            fn call(&self, frame: &Frame<'_>, args: &dyn Args, sink: &mut dyn Sink) -> Result<(), CallError> {
                const EXPECTED: usize = <[&str]>::len(&[$(stringify!($param)),*]);
                let mut position = 0usize;
                $(let $frame = frame;)?
                $(let $param = <$param as CallParam>::from_args(args, &mut position, EXPECTED, frame)?;)*
                (self.function)($($frame,)? $($param),*).into_sink(sink, frame)
            }
        }

        impl<F, R, $($param),*> IntoCallable<fn($($frame_type,)? $($param),*) -> R> for F
        where
            F: Fn($($frame_type,)? $($param),*) -> R + Send + Sync + 'static,
            R: IntoSink + 'static,
            $($param: CallParam + 'static,)*
        {
            fn into_callable(self) -> Arc<dyn Callable> {
                Arc::new(TypedFunction::<F, fn($($frame_type,)? $($param),*) -> R> {
                    function: self,
                    marker: PhantomData,
                })
            }

            fn signature() -> Signature {
                Signature {
                    params: vec![$(Param {
                        name: None,
                        script_type: <$param as CallParam>::script_type(),
                    }),*],
                    returns: <R as IntoSink>::script_type(),
                }
            }
        }
    };
}

variadics_please::all_tuples!(impl_typed_function, 0, 13, T);
