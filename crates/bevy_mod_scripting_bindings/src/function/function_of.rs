//! Functions passed to and from scripts, documented with their signature, see [`FunctionOf`].

use std::{marker::PhantomData, sync::Arc};

use bevy_mod_scripting_call::{Callable, FromArg, IntoSink, ScriptTypeDescriptor};

use crate::function::documented::{DescribeArg, DescribeReturn, Documented};

/// A function, documented with the types of its arguments, as a tuple, and of what it returns, i.e.
/// `FunctionOf<(V<Entity>,), bool>` is `fun(arg1: Entity): boolean` in Lua. `()` takes no arguments, and returns
/// nothing. It converts like the `Arc<dyn Callable>` it holds, call it with [`FunctionCallContext::call`](crate::FunctionCallContext::call).
///
/// ```rust,ignore
/// fn on_hit(ctxt: FunctionCallContext, callback: FunctionOf<(V<Entity>, f32), bool>) -> Result<(), InteropError> { .. }
/// ```
pub type FunctionOf<Args, R = ()> = Documented<Arc<dyn Callable>, FunctionOfDoc<Args, R>>;

/// Documents [`FunctionOf`] with the arguments `Args` and what it returns, `R`.
pub struct FunctionOfDoc<Args, R>(PhantomData<fn(Args) -> R>);

/// The parameters of a function taking `Args`, a tuple, or `()` for none.
fn params<Args: IntoSink>() -> Vec<ScriptTypeDescriptor> {
    match Args::script_type() {
        ScriptTypeDescriptor::Tuple(params) => params,
        _ => Vec::new(),
    }
}

/// A function scripts pass, which Rust calls.
impl<Args: IntoSink, R: FromArg> DescribeArg for FunctionOfDoc<Args, R> {
    fn script_type(_: ScriptTypeDescriptor) -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::FunctionOf {
            params: params::<Args>(),
            returns: Box::new(R::script_type()),
        }
    }
}

/// A function returned to scripts, which they call.
impl<Args: IntoSink, R: IntoSink> DescribeReturn for FunctionOfDoc<Args, R> {
    fn script_type(_: ScriptTypeDescriptor) -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::FunctionOf {
            params: params::<Args>(),
            returns: Box::new(R::script_type()),
        }
    }
}
