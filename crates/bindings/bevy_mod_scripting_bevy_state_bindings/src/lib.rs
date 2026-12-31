//! Script bindings for bevy app states.
//!
//! States are read and set through the `State<T>` and `NextState<T>` resources of a state type `T`.

use bevy_app::{App, Plugin};
// `script_bindings` expects these in scope
use bevy_ecs::world::World;
use bevy_mod_scripting_bindings::{
    FunctionCallContext, InteropError, MemberKey, ReflectReference, ResourceType, TypeIndex,
    UnionV, WorldExtensions, copied_value,
    function::generics::{A, TypeOf, ValueOf},
    type_info_of, with_reflect_mut,
};
use bevy_mod_scripting_derive::script_bindings;
use bevy_reflect::{
    enums::{DynamicEnum, DynamicVariant},
    tuple::DynamicTuple,
};

/// Registers the state script bindings.
#[derive(Default)]
pub struct BevyStateBindingsPlugin;

impl Plugin for BevyStateBindingsPlugin {
    fn finish(&self, app: &mut App) {
        let registry = app
            .world()
            .resource::<bevy_ecs::reflect::AppTypeRegistry>()
            .clone();
        bevy_mod_scripting_bindings::set_crate_script_namespaces(
            &mut registry.write(),
            &["bevy_state"],
            "state",
        );
    }

    fn build(&self, app: &mut App) {
        let world = app.world_mut();
        register_world_state_functions(world);
    }
}

#[script_bindings(
    remote,
    name = "world_state_functions",
    bms_bindings_path = "bevy_mod_scripting_bindings",
    in_namespace = "bms.world"
)]
impl World {
    /// The current value of the state of the given type, or nil if the app has no such state.
    ///
    /// The state type is passed as the type itself, i.e. `world.get_state(game.GameState)`.
    fn get_state(
        ctxt: FunctionCallContext,
        state_type: TypeOf<TypeIndex, A>,
    ) -> Result<Option<ValueOf<A>>, InteropError> {
        let world = ctxt.world()?;
        let state_path = format!(
            "bevy_state::state::resources::State<{}>",
            type_info_of(&ctxt, state_type.into_inner())?.type_path()
        );
        let Some(resource) = resource_by_path(&ctxt, &state_path)? else {
            return Ok(None);
        };
        let Some(mut reference) = world.get_resource(resource)? else {
            return Ok(None);
        };
        // the state value is the only field of the `State<T>` resource
        reference.field(ctxt.schema()?, MemberKey::Index(0))?;
        Ok(Some(ValueOf::new(reference)))
    }

    /// Sets the state to change to in the next state transition, for the type of the given state value.
    ///
    /// Errors if the value is not of a state type that the app has.
    fn set_next_state(
        ctxt: FunctionCallContext,
        value: ReflectReference,
    ) -> Result<(), InteropError> {
        let world = ctxt.world()?;
        let state_value = copied_value(ctxt.frame(), &value)?;
        let type_name = state_value
            .get_represented_type_info()
            .map(|info| info.type_path_table().path())
            .ok_or_else(|| InteropError::str("cannot determine the type of the state value"))?;
        let resource = resource_by_path(
            &ctxt,
            &format!("bevy_state::state::resources::NextState<{type_name}>"),
        )?
        .ok_or_else(|| {
            InteropError::string(format!("`{type_name}` is not a state type of the app"))
        })?;
        let reference = world.get_resource(resource)?.ok_or_else(|| {
            InteropError::string(format!(
                "the state `{type_name}` is not inserted in the app"
            ))
        })?;
        let mut pending_fields = DynamicTuple::default();
        pending_fields.insert_boxed(state_value);
        let pending = DynamicEnum::new("Pending", DynamicVariant::Tuple(pending_fields));
        with_reflect_mut(ctxt.frame(), &reference, |next_state| {
            next_state
                .try_apply(&pending)
                .map_err(|e| InteropError::string(format!("could not set the next state: {e}")))
        })
    }
}

/// The resource with the given type path, or `None` if the app has no such resource type.
fn resource_by_path(
    ctxt: &FunctionCallContext,
    path: &str,
) -> Result<Option<ResourceType>, InteropError> {
    let world = ctxt.world()?;
    let Some(Ok(type_index)) = world.get_type_by_name(path)?.map(UnionV::into_left) else {
        return Ok(None);
    };
    Ok(ResourceType::of(ctxt.schema()?, type_index).ok())
}
