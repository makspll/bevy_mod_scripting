//! Rust functions as [`Callable`]s: parameters read through [`CallParam`], the result written through [`IntoSink`].
//!
//! Parameters may be injected by the call anywhere (`|world: WorldGuard, entity: u64, scale: Injected<R<Scale>>| ..`), and
//! [`crate::Rest`] goes last for any number of trailing arguments. What its parameters and result need from the schema
//! is resolved once, by [`Callable::resolve`] when the registry is frozen.

use crate::{
    Args, CallAccess, CallParam, Callable, Frame, InteropError, IntoSink, Param, Signature, Sink,
};
use bevy_mod_scripting_schema::{Schema, SchemaId};
use bevy_mod_scripting_world::CallScope;
use std::{
    marker::PhantomData,
    sync::{Arc, OnceLock},
};

/// A Rust function scripts can call. `Marker` is its signature (`fn(A, B) -> R`), to tell the impls apart.
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be called by scripts",
    label = "every parameter must be a `CallParam` and the result an `IntoSink`",
    note = "`R<T>`/`M<T>` borrow only as a whole parameter, `Option<R<T>>`, a `Union` arm or `Option<Union>`; nested (in `Vec`, `UnionV`, fields...) take `V<T>` (a copy) or `ReflectReference`"
)]
pub trait IntoCallable<Marker>: Send + Sync + 'static {
    /// The function as a [`Callable`].
    fn into_callable(self) -> Arc<dyn Callable>;

    /// The function's signature, as scripts see it.
    fn signature() -> Signature
    where
        Self: Sized;
}

/// What a typed function resolved from the schema.
struct Resolution<Resolved> {
    /// The schema resolved against, the only one the function is called with
    schema: SchemaId,
    /// What its parameters and result resolved, in order
    resolved: Resolved,
    /// What it claims on every call
    access: CallAccess,
    /// How many arguments scripts pass, for errors
    expected: usize,
}

/// A typed function, called through the protocol.
struct TypedFunction<F, Marker, Resolved> {
    function: F,
    resolution: OnceLock<Resolution<Resolved>>,
    marker: PhantomData<fn() -> Marker>,
}

/// Extra arguments are ignored.
///
/// The call opens a [`CallScope`] when the frame has a world and a parameter borrows from it
/// ([`CallAccess::needs_scope`]), and claims the declared access in it. The result is
/// written while the scope is open, since it may come from a borrowed parameter.
macro_rules! impl_typed_function {
    ($($param:ident),*) => {
        #[allow(non_snake_case, unused_variables, unused_mut, dead_code)]
        impl<F, R, $($param),*> Callable
            for TypedFunction<
                F,
                fn($($param),*) -> R,
                ($(<$param as CallParam>::Resolved,)* <R as IntoSink>::Resolved,),
            >
        where
            F: Fn($($param),*) -> R + Send + Sync + 'static,
            F: for<'s> Fn($(<$param as CallParam>::Item<'s>),*) -> R,
            R: IntoSink + 'static,
            $($param: CallParam + 'static,)*
        {
            fn call(&self, frame: &Frame<'_>, args: &dyn Args, sink: &mut dyn Sink) -> Result<(), InteropError> {
                let resolution = self.resolution.get().ok_or(InteropError::Unresolved)?;
                // without a schema, parameters using what they resolved fail with `NoSchema` themselves
                if let Ok(schema) = frame.schema() && !resolution.schema.matches(schema.id()) {
                    return Err(InteropError::OtherSchema);
                }
                let ($($param,)* returns,) = resolution.resolved;
                let expected = resolution.expected;
                let mut run = |scope: Option<&CallScope<'_>>| -> Result<(), InteropError> {
                    let mut position = 0usize;
                    // SAFETY: resolved against the frame's schema (checked above), the declared access is claimed in
                    // `scope` before `run`
                    $(let start = position;
                    let $param = unsafe { <$param as CallParam>::from_args(args, &mut position, expected, $param, frame, scope) }
                        .map_err(|error| error.at_argument(start))?;)*
                    // SAFETY: as above
                    unsafe { (self.function)($($param),*).into_sink(returns, sink, frame) }
                };
                match frame.world() {
                    Ok(world) if resolution.access.needs_scope() => world.with_call_scope(|scope| {
                        resolution.access.claim(scope)?;
                        run(Some(scope))
                    }),
                    _ => run(None),
                }
            }

            fn resolve(&self, schema: &Schema) -> Result<(), InteropError> {
                if let Some(resolution) = self.resolution.get() {
                    return match resolution.schema.matches(schema.id()) {
                        true => Ok(()),
                        false => Err(InteropError::OtherSchema),
                    };
                }
                let mut access = CallAccess::default();
                // SAFETY: only called with frames carrying `schema`, checked per call
                let resolved = unsafe {
                    ($(<$param as CallParam>::resolve(schema, &mut access)?,)* <R as IntoSink>::resolve(schema)?,)
                };
                let expected = 0 $(+ usize::from(<$param as CallParam>::script_type().is_some()))*;
                let resolution = Resolution { schema: schema.id(), resolved, access, expected };
                // a concurrent resolve may have won, against another schema
                match self.resolution.set(resolution) {
                    Ok(()) => Ok(()),
                    Err(_) => self.resolve(schema),
                }
            }
        }

        impl<F, R, $($param),*> IntoCallable<fn($($param),*) -> R> for F
        where
            F: Fn($($param),*) -> R + Send + Sync + 'static,
            F: for<'s> Fn($(<$param as CallParam>::Item<'s>),*) -> R,
            R: IntoSink + 'static,
            $($param: CallParam + 'static,)*
        {
            fn into_callable(self) -> Arc<dyn Callable> {
                Arc::new(TypedFunction::<
                    F,
                    fn($($param),*) -> R,
                    ($(<$param as CallParam>::Resolved,)* <R as IntoSink>::Resolved,),
                > {
                    function: self,
                    resolution: OnceLock::new(),
                    marker: PhantomData,
                })
            }

            fn signature() -> Signature {
                #[allow(unused_mut, reason = "no parameters")]
                let mut params: Vec<Param> = Vec::new();
                let mut injected: Vec<usize> = Vec::new();
                let script_types: [Option<crate::ScriptTypeDescriptor>; 0 $(+ { let _ = stringify!($param); 1 })*] =
                    [$(<$param as CallParam>::script_type()),*];
                for (position, script_type) in script_types.into_iter().enumerate() {
                    match script_type {
                        Some(script_type) => params.push(Param { name: None, script_type }),
                        None => injected.push(position),
                    }
                }
                Signature {
                    params,
                    returns: <R as IntoSink>::script_type(),
                    injected,
                }
            }
        }
    };
}

variadics_please::all_tuples!(impl_typed_function, 0, 13, T);
