//! [`FunctionCallContext`]: what a function asks the call for, besides its arguments.

use crate::{PartialReflectExt, ReflectReference};
use bevy_asset::{ReflectHandle, UntypedHandle};
use bevy_mod_scripting_call::{
    Args, CallAccess, CallParam, Frame, InteropError, IntoSink, Reprs, ScriptTypeDescriptor,
    with_reflect,
};
use bevy_mod_scripting_schema::Schema;
use bevy_mod_scripting_value::ScriptValue;
use bevy_mod_scripting_world::{CallScope, WorldGuard};
use bevy_reflect::PartialReflect;
use std::any::TypeId;

/// The call's frame, injected (scripts don't pass it): the world and the schema references are walked with.
///
/// ```rust,ignore
/// fn spawn(ctxt: FunctionCallContext) -> Result<V<Entity>, InteropError> {
///     Ok(V(ctxt.world()?.spawn()?))
/// }
/// ```
#[derive(Clone, Copy)]
pub struct FunctionCallContext<'s> {
    frame: &'s Frame<'s>,
}

impl<'s> FunctionCallContext<'s> {
    /// The context of a call given `frame`.
    pub fn new(frame: &'s Frame<'s>) -> Self {
        Self { frame }
    }

    /// The world, or [`InteropError::NoWorld`].
    pub fn world(&self) -> Result<WorldGuard<'s>, InteropError> {
        self.frame.world().cloned()
    }

    /// The schema, or [`InteropError::NoSchema`].
    pub fn schema(&self) -> Result<&'s Schema, InteropError> {
        self.frame.schema()
    }

    /// How values cross into scripts, to convert them with.
    pub fn reprs(&self) -> Result<&'s Reprs, InteropError> {
        self.frame.reprs()
    }

    /// The frame, to call other functions with.
    pub fn frame(&self) -> &'s Frame<'s> {
        self.frame
    }

    /// Whether the caller counts from 1 (Lua): indices it passes are converted to 0-based ones, and back.
    pub fn convert_to_0_indexed(&self) -> bool {
        self.frame.one_indexed()
    }

    /// `value` converted as a function would return it, kept as a [`ScriptValue`] (i.e. to put it in a table).
    pub fn to_script_value<T: IntoSink>(&self, value: T) -> Result<ScriptValue, InteropError> {
        // SAFETY: resolved against the frame's schema
        unsafe {
            let resolved = T::resolve(self.schema()?)?;
            let mut script_value = ScriptValue::Unit;
            value.into_sink(resolved, &mut script_value, self.frame)?;
            Ok(script_value)
        }
    }

    /// `value` as an owned value of the type `type_id`, to apply or insert by reflection: possibly a dynamic one (a
    /// struct built from a table has only the fields the table has).
    pub fn boxed(
        &self,
        type_id: TypeId,
        value: &ScriptValue,
    ) -> Result<Box<dyn PartialReflect>, InteropError> {
        let type_index = self
            .schema()?
            .type_index_of(type_id)
            .ok_or(InteropError::NoTypeTable("a value passed by a script"))?;
        let reprs = self.reprs()?;
        let mut boxed = None;
        value.with_arg(&mut |arg| {
            boxed = Some(reprs.boxed(self.frame, type_index, arg)?);
            Ok(())
        })?;
        boxed.ok_or(InteropError::str("value not lent"))
    }

    /// `key` as a 0-based position in a list or array, the same as for `v[key]`.
    pub fn position(&self, key: &ScriptValue) -> Result<usize, InteropError> {
        let mut position = None;
        key.with_arg(&mut |arg| {
            position = Some(super::lookup::position(self.frame, arg)?);
            Ok(())
        })?;
        position.ok_or(InteropError::str("value not lent"))
    }

    /// Allocates `value` for scripts, made concrete first if it's a dynamic stand-in (a `DynamicStruct`).
    pub fn allocate(
        &self,
        value: Box<dyn PartialReflect>,
    ) -> Result<ReflectReference, InteropError> {
        let value = match value.try_into_reflect() {
            Ok(value) => value.into_partial_reflect(),
            Err(dynamic) => <dyn PartialReflect>::from_reflect(dynamic.as_ref(), self.world()?)?
                .into_partial_reflect(),
        };
        Ok(ReflectReference::allocated_boxed(value, self.schema()?)?)
    }

    /// The handle `reference` points to, of any asset type, through its [`ReflectHandle`] type data.
    pub fn asset_handle(
        &self,
        reference: &ReflectReference,
    ) -> Result<UntypedHandle, InteropError> {
        let world = self.world()?;
        let type_registry = world.type_registry();
        with_reflect(self.frame, reference, |value| {
            let value = value.try_as_reflect().ok_or_else(|| {
                InteropError::str("an asset handle must be a reflected value, not a dynamic one")
            })?;
            let handle_type_id = value.as_any().type_id();
            let type_registry = type_registry.read();
            let reflect_handle = type_registry
                .get_type_data::<ReflectHandle>(handle_type_id)
                .ok_or_else(|| {
                    InteropError::missing_type_data(value.reflect_type_path(), "ReflectHandle")
                        .with_context(
                            "ensure the asset is registered with `App::register_asset_reflect`",
                        )
                })?;
            reflect_handle
                .downcast_handle_untyped(value.as_any())
                .ok_or_else(|| InteropError::str("not an asset handle"))
        })
    }
}

impl CallParam for FunctionCallContext<'_> {
    type Item<'s> = FunctionCallContext<'s>;
    type Resolved = ();

    unsafe fn resolve(_: &Schema, _: &mut CallAccess) -> Result<(), InteropError> {
        Ok(())
    }

    unsafe fn from_args<'s>(
        _: &dyn Args,
        _: &mut usize,
        _: usize,
        _: (),
        frame: &'s Frame<'s>,
        _: Option<&'s CallScope<'_>>,
    ) -> Result<FunctionCallContext<'s>, InteropError> {
        Ok(FunctionCallContext { frame })
    }

    fn script_type() -> Option<ScriptTypeDescriptor> {
        None
    }
}
