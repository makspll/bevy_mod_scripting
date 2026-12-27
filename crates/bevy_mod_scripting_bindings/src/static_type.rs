//! Types as scripts see them: a [`TypeIndex`], what `Vec3` is in `Vec3.new{}`.

use std::any::TypeId;

use crate::{FunctionCallContext, InteropError};
use bevy_mod_scripting_schema::{Schema, TypeIndex};
use bevy_mod_scripting_world::WorldGuard;
use bevy_reflect::{CreateTypeData, TypeInfo};

/// Type data keeping the constructors off a type, i.e. `MyType.new{}`, for types scripts don't make that way, such as
/// registrations. Read by the constructors' group predicate:
///
/// ```rust,ignore
/// #[derive(Reflect)]
/// #[reflect(NoConstructor)]
/// struct Handle { .. }
/// ```
#[derive(Clone)]
pub struct ReflectNoConstructor;

impl<T> CreateTypeData<T> for ReflectNoConstructor {
    fn create_type_data(_: ()) -> Self {
        ReflectNoConstructor
    }
}

/// The Rust type of the table `type_index`, or an error for script-declared types.
pub fn rust_type_id(schema: &Schema, type_index: TypeIndex) -> Result<TypeId, InteropError> {
    schema
        .type_table(type_index)
        .and_then(|table| table.backing.type_id())
        .ok_or(InteropError::str("the type is not a Rust type"))
}

/// The type information of the Rust type of `type_index`.
pub fn type_info_of(
    ctxt: &FunctionCallContext,
    type_index: TypeIndex,
) -> Result<&'static TypeInfo, InteropError> {
    registered_type_info(&ctxt.world()?, rust_type_id(ctxt.schema()?, type_index)?)
}

/// Finds the type information of the registered type with the given id.
pub fn registered_type_info(
    world: &WorldGuard,
    type_id: TypeId,
) -> Result<&'static TypeInfo, InteropError> {
    let registry = world.type_registry();
    let registry = registry.read();
    registry
        .get_type_info(type_id)
        .ok_or_else(|| InteropError::message(format!("type with id {type_id:?} is not registered")))
}
