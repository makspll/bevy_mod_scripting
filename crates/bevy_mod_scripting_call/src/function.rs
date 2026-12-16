//! Rust functions as [`Callable`]s: parameters read through [`CallParam`], the result written through [`IntoSink`].
//!
//! A function may take the [`Frame`] first (`|frame: &Frame, entity: u64| ..`), and [`crate::Rest`] last for any
//! number of trailing arguments. What its parameters and result need from the schema is resolved once, by
//! [`Callable::resolve`] when the registry is frozen.

use crate::{Args, CallError, CallParam, Callable, Frame, IntoSink, Param, Signature, Sink};
use bevy_mod_scripting_schema::Schema;
use bevy_mod_scripting_world::CallScope;
use std::{
    marker::PhantomData,
    sync::{Arc, OnceLock},
};

/// A Rust function scripts can call. `Marker` is its signature (`fn(A, B) -> R`), to tell the impls apart.
pub trait IntoCallable<Marker>: Send + Sync + 'static {
    /// The function as a [`Callable`].
    fn into_callable(self) -> Arc<dyn Callable>;

    /// The function's signature, as scripts see it.
    fn signature() -> Signature
    where
        Self: Sized;
}

/// A typed function, called through the protocol. `Resolved` holds what its parameters and result resolved from the
/// schema, in order.
struct TypedFunction<F, Marker, Resolved> {
    function: F,
    resolved: OnceLock<Resolved>,
    marker: PhantomData<fn() -> Marker>,
}

/// Extra arguments are ignored. Each arity has two impls: without and with a leading `&Frame`.
///
/// The call opens a [`CallScope`] when the frame has a world. The result is written while the scope is open, since it
/// may come from a borrowed parameter.
macro_rules! impl_typed_function {
    ($($param:ident),*) => {
        impl_typed_function!(@impl [] [] $($param),*);
        impl_typed_function!(@impl [frame] [&Frame<'_>,] $($param),*);
    };

    (@impl [$($frame:ident)?] [$($frame_type:ty,)?] $($param:ident),*) => {
        #[allow(non_snake_case, unused_variables, unused_mut, dead_code)]
        impl<F, R, $($param),*> Callable
            for TypedFunction<
                F,
                fn($($frame_type,)? $($param),*) -> R,
                ($(<$param as CallParam>::Resolved,)* <R as IntoSink>::Resolved,),
            >
        where
            F: Fn($($frame_type,)? $($param),*) -> R + Send + Sync + 'static,
            F: for<'s> Fn($($frame_type,)? $(<$param as CallParam>::Item<'s>),*) -> R,
            R: IntoSink + 'static,
            $($param: CallParam + 'static,)*
        {
            fn call(&self, frame: &Frame<'_>, args: &dyn Args, sink: &mut dyn Sink) -> Result<(), CallError> {
                const EXPECTED: usize = <[&str]>::len(&[$(stringify!($param)),*]);
                let ($($param,)* returns,) = *self.resolved.get().ok_or(CallError::Unresolved)?;
                let mut run = |scope: Option<&CallScope<'_>>| -> Result<(), CallError> {
                    let mut position = 0usize;
                    $(let $frame = frame;)?
                    $(let $param = <$param as CallParam>::from_args(args, &mut position, EXPECTED, $param, frame, scope)?;)*
                    (self.function)($($frame,)? $($param),*).into_sink(returns, sink, frame)
                };
                match &frame.world {
                    Some(world) => world.with_call_scope(|scope| run(Some(scope))),
                    None => run(None),
                }
            }

            fn resolve(&self, schema: &Schema) -> Result<(), CallError> {
                if self.resolved.get().is_none() {
                    let resolved = ($(<$param as CallParam>::resolve(schema)?,)* <R as IntoSink>::resolve(schema)?,);
                    // a concurrent resolve resolved the same
                    let _ = self.resolved.set(resolved);
                }
                Ok(())
            }
        }

        impl<F, R, $($param),*> IntoCallable<fn($($frame_type,)? $($param),*) -> R> for F
        where
            F: Fn($($frame_type,)? $($param),*) -> R + Send + Sync + 'static,
            F: for<'s> Fn($($frame_type,)? $(<$param as CallParam>::Item<'s>),*) -> R,
            R: IntoSink + 'static,
            $($param: CallParam + 'static,)*
        {
            fn into_callable(self) -> Arc<dyn Callable> {
                Arc::new(TypedFunction::<
                    F,
                    fn($($frame_type,)? $($param),*) -> R,
                    ($(<$param as CallParam>::Resolved,)* <R as IntoSink>::Resolved,),
                > {
                    function: self,
                    resolved: OnceLock::new(),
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
