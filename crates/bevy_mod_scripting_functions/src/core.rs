//! Contains functions defined by the [`bevy_mod_scripting_core`] crate

use bevy_mod_scripting_asset::ScriptAsset;
use bevy_mod_scripting_script::{Recipients, ScriptAttachment};
use std::collections::VecDeque;

use bevy_app::App;
use bevy_asset::{AssetServer, Handle};
use bevy_ecs::{
    entity::Entity,
    prelude::AppTypeRegistry,
    schedule::{InternedSystemSet, Schedules},
    world::World,
};
use bevy_mod_scripting_bindings::{
    AppScriptNamespaceMembers, BoundFields, BundleType, Callable, ComponentType, EnumVariantExt,
    EnumVariantRef, FunctionCallContext, FunctionOf, InteropError, IntoCallable, LookupOn,
    NamespaceValue, PartialReflectExt, QueuedScriptCallback, R, ReflectNoConstructor,
    ReflectReference, RegisteredFunction, ResourceType, Rest, ScriptEventType, ScriptMember,
    ScriptQueryBuilder, ScriptQueryRow, ScriptTypeDescriptor, ScriptValue, SystemQuery, TypeByName,
    TypeIndex, UnionV, V, WorldExtensions,
    construct::construct_reference,
    function::generics::{A, TypeOf, ValueOf},
    members_on, rust_type_id, type_info_of, type_namespace,
};
use bevy_mod_scripting_call::{copied_value, with_reflect, with_reflect_mut};
use bevy_mod_scripting_core::script_system::{
    ManageScriptSystems, ScriptRunCondition, ScriptSystemBuilder,
};
use bevy_mod_scripting_derive::{ScriptData, script_bindings};
use bevy_mod_scripting_schema::ElementKey;
use bevy_reflect::PartialReflect;
use bevy_reflect::{ReflectRef, TypeInfo, TypeRegistration, Typed};
use bevy_system_reflection::{ReflectSchedule, ReflectSystem, ReflectSystemSet};
use std::{
    any::TypeId,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

#[allow(unused_variables, reason = "feature flags")]
pub fn register_bevy_bindings(app: &mut App) {
    #[cfg(feature = "bevy_animation")]
    app.add_plugins(bevy_mod_scripting_bevy_animation_bindings::BevyAnimationBindingsPlugin);
    #[cfg(feature = "bevy_asset")]
    app.add_plugins(bevy_mod_scripting_bevy_asset_bindings::BevyAssetBindingsPlugin);
    #[cfg(feature = "bevy_audio")]
    app.add_plugins(bevy_mod_scripting_bevy_audio_bindings::BevyAudioBindingsPlugin);
    #[cfg(feature = "bevy_camera")]
    app.add_plugins(bevy_mod_scripting_bevy_camera_bindings::BevyCameraBindingsPlugin);
    #[cfg(feature = "bevy_color")]
    app.add_plugins(bevy_mod_scripting_bevy_color_bindings::BevyColorBindingsPlugin);
    #[cfg(feature = "bevy_ecs")]
    app.add_plugins(bevy_mod_scripting_bevy_ecs_bindings::BevyEcsBindingsPlugin);
    #[cfg(feature = "bevy_gizmos")]
    app.add_plugins(bevy_mod_scripting_bevy_gizmos_bindings::BevyGizmosBindingsPlugin);
    #[cfg(feature = "bevy_input")]
    app.add_plugins(bevy_mod_scripting_bevy_input_bindings::BevyInputBindingsPlugin);
    #[cfg(feature = "bevy_math")]
    app.add_plugins(bevy_mod_scripting_bevy_math_bindings::BevyMathBindingsPlugin);
    #[cfg(feature = "bevy_render")]
    app.add_plugins(bevy_mod_scripting_bevy_render_bindings::BevyRenderBindingsPlugin);
    #[cfg(feature = "bevy_sprite")]
    app.add_plugins(bevy_mod_scripting_bevy_sprite_bindings::BevySpriteBindingsPlugin);
    #[cfg(feature = "bevy_state")]
    app.add_plugins(bevy_mod_scripting_bevy_state_bindings::BevyStateBindingsPlugin);
    #[cfg(feature = "bevy_text")]
    app.add_plugins(bevy_mod_scripting_bevy_text_bindings::BevyTextBindingsPlugin);
    #[cfg(feature = "bevy_time")]
    app.add_plugins(bevy_mod_scripting_bevy_time_bindings::BevyTimeBindingsPlugin);
    #[cfg(feature = "bevy_transform")]
    app.add_plugins(bevy_mod_scripting_bevy_transform_bindings::BevyTransformBindingsPlugin);
    #[cfg(feature = "bevy_ui")]
    app.add_plugins(bevy_mod_scripting_bevy_ui_bindings::BevyUiBindingsPlugin);
    #[cfg(feature = "bevy_window")]
    app.add_plugins(bevy_mod_scripting_bevy_window_bindings::BevyWindowBindingsPlugin);
}

/// A function scripts can call, as `functions` lists it.
#[derive(ScriptData)]
#[script_data(bms_bindings_path = "bevy_mod_scripting_bindings", namespace = "bms")]
pub struct FunctionSummary {
    /// Its name
    pub name: String,
    /// What it's called with, the injected parameters left out
    pub params: Vec<ParamSummary>,
    /// What it returns, i.e. `Vec3?`
    pub returns: String,
    /// Its documentation
    pub docs: Option<String>,
}

/// A parameter of a [`FunctionSummary`].
#[derive(ScriptData)]
#[script_data(bms_bindings_path = "bevy_mod_scripting_bindings", namespace = "bms")]
pub struct ParamSummary {
    /// Its name, if registered with one
    pub name: Option<String>,
    /// How scripts pass it, i.e. `number[]`
    pub script_type: String,
}

impl From<&RegisteredFunction> for FunctionSummary {
    fn from(function: &RegisteredFunction) -> Self {
        FunctionSummary {
            name: function.name.to_string(),
            params: function
                .signature
                .params
                .iter()
                .map(|param| ParamSummary {
                    name: param.name.as_deref().map(str::to_owned),
                    script_type: param.script_type.to_string(),
                })
                .collect(),
            returns: function.signature.returns.to_string(),
            docs: function.docs.as_deref().map(str::to_owned),
        }
    }
}

#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "world_functions",
    in_namespace = "bms.world"
)]
impl World {
    /// Retrieves a type by its full path: the type itself, as if imported from its namespace, or the component
    /// registered by a script.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `type_name`: The full path of the type to retrieve, i.e. `bevy_transform::components::transform::Transform` or `script.my_game.Enemy`.
    /// Returns:
    /// * `type`: The type, if it exists.
    fn get_type_by_name(
        ctxt: FunctionCallContext,
        type_name: TypeOf<String, A>,
    ) -> Result<Option<TypeOf<TypeByName, A>>, InteropError> {
        profiling::function_scope!("get_type_by_name");
        let world = ctxt.world()?;
        Ok(world
            .get_type_by_name(&type_name.into_inner())?
            .map(TypeOf::new))
    }

    /// Retrieves the variant of an enum by name.
    ///
    /// This is the same as accessing `MyEnum.Variant`, but works for variants which share a name with a function.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `registration`: The enum type.
    /// * `variant_name`: The name of the variant.
    /// Returns:
    /// * `variant`: The variant, if the type is an enum with such a variant.
    fn get_enum_variant(
        ctxt: FunctionCallContext,
        registration: TypeIndex,
        variant_name: String,
    ) -> Result<Option<EnumVariantRef>, InteropError> {
        profiling::function_scope!("get_enum_variant");
        let type_info = type_info_of(&ctxt, registration)?;
        Ok(EnumVariantRef::from_name(
            registration,
            type_info,
            &variant_name,
        ))
    }

    /// Retrieves the schedule with the given name, Also ensures the schedule is initialized before returning it.
    ///
    /// Schedules in bevy are "containers" for systems, each schedule runs separately and contains different systems.
    ///
    /// By default among others bevy contains the following schedules:
    /// - `Update`: Runs every frame.
    /// - `PostUpdate`: Runs after the `Update` schedule.
    /// - `FixedUpdate`: Runs at a fixed rate.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `name`: The name of the schedule to retrieve.
    /// Returns:
    /// * `schedule`: The schedule with the given name, if it exists
    fn get_schedule_by_name(
        ctxt: FunctionCallContext,
        name: String,
    ) -> Result<Option<V<ReflectSchedule>>, InteropError> {
        profiling::function_scope!("get_schedule_by_name");
        let world = ctxt.world()?;
        let schedule = match world.get_schedule_by_name(name) {
            Some(schedule) => schedule,
            None => return Ok(None),
        };

        // checks the schedule exists in this world, and builds it so its systems can be listed
        world
            .scope_schedule(&schedule, |world, schedule| schedule.initialize(world))?
            .map_err(InteropError::external)?;

        Ok(Some(schedule.into()))
    }

    /// Tries to retrieve the given component type on an entity.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `entity`: The entity to retrieve the component from.
    /// * `registration`: The component to retrieve.
    /// Returns:
    /// * `component`: The component on the entity, if it exists.
    fn get_component(
        ctxt: FunctionCallContext,
        entity: V<Entity>,
        registration: TypeOf<ComponentType, A>,
    ) -> Result<Option<ValueOf<A>>, InteropError> {
        profiling::function_scope!("get_component");
        let world = ctxt.world()?;
        let val = world.get_component(*entity, registration.into_inner())?;
        Ok(val.map(ValueOf::new))
    }

    /// Checks if the given entity has the given component.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `entity`: The entity to check.
    /// * `registration`: The component to check for.
    /// Returns:
    /// * `has_component`: Whether the entity has the component.
    fn has_component(
        ctxt: FunctionCallContext,
        entity: V<Entity>,
        registration: ComponentType,
    ) -> Result<bool, InteropError> {
        profiling::function_scope!("has_component");
        let world = ctxt.world()?;
        world.has_component(*entity, registration)
    }

    /// Removes the given component from the entity.
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `entity`: The entity to remove the component from.
    /// * `registration`: The component to remove.
    /// Returns:
    /// * `result`: Nothing if the component was removed successfully or didn't exist in the first place.
    fn remove_component(
        ctxt: FunctionCallContext,
        entity: V<Entity>,
        registration: ComponentType,
    ) -> Result<(), InteropError> {
        profiling::function_scope!("remove_component");
        let world = ctxt.world()?;
        world.remove_component(*entity, registration)
    }

    /// Retrieves the resource with the given registration.
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `registration`: The registration of the resource to retrieve.
    /// Returns:
    /// * `resource`: The resource, if it exists.
    fn get_resource(
        ctxt: FunctionCallContext,
        registration: TypeOf<ResourceType, A>,
    ) -> Result<Option<ValueOf<A>>, InteropError> {
        profiling::function_scope!("get_resource");
        let world = ctxt.world()?;
        let val = world.get_resource(registration.into_inner())?;
        Ok(val.map(ValueOf::new))
    }

    /// Checks if the world has the given resource.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `registration`: The registration of the resource to check for.
    /// Returns:
    /// * `has_resource`: Whether the world has the resource.
    fn has_resource(
        ctxt: FunctionCallContext,
        registration: ResourceType,
    ) -> Result<bool, InteropError> {
        profiling::function_scope!("has_resource");
        let world = ctxt.world()?;
        world.has_resource(registration)
    }

    /// Removes the given resource from the world.
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `registration`: The resource to remove.
    /// Returns:
    /// * `result`: Nothing if the resource was removed successfully or didn't exist in the first place.
    fn remove_resource(
        ctxt: FunctionCallContext,
        registration: ResourceType,
    ) -> Result<(), InteropError> {
        profiling::function_scope!("remove_resource");
        let world = ctxt.world()?;
        world.remove_resource(registration)
    }

    /// Adds an observer which runs the callback `callback` of the calling script whenever an event of the given type is triggered.
    ///
    /// The callback is a normal script callback: either a function registered with `register_callback`, or a top level function with that name.
    /// It receives a copy of the event (or the payload, for script events), and is run by the same machinery as other callbacks:
    /// right after the operation which triggered the event, unless the script's context is busy running another callback
    /// (e.g. the one that triggered the event), in which case it runs as soon as that callback finishes.
    /// Observers never re-enter a running script. The order in which the observers of an event run is unspecified.
    /// Removed component data is no longer available inside the callback. Errors of the callback are reported like those of other callbacks.
    ///
    /// The event type must have `#[reflect(Event)]`. The lifecycle events (`AddEvent`, `InsertEvent`, `DiscardEvent`,
    /// `RemoveEvent`, `DespawnEvent`, imported with `import_namespace("ecs")`) are supported out of the box, and run for the given components.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `event`: The type of the event to observe, or an event registered with `register_new_event`.
    /// * `callback`: The label of the callback to run, receives the event.
    /// * `components`: The components the observer is interested in, for component lifecycle events. Ignored for script events.
    /// * `entities`: If given, the observer only runs for these entities. Ignored for script events.
    /// Returns:
    /// * `observer`: The observer entity, despawn it to remove the observer.
    fn add_observer(
        ctxt: FunctionCallContext,
        event: UnionV<TypeIndex, ScriptEventType>,
        callback: String,
        components: Option<Vec<ComponentType>>,
        entities: Option<Vec<V<Entity>>>,
    ) -> Result<V<Entity>, InteropError> {
        profiling::function_scope!("add_observer");
        let world = ctxt.world()?;
        let attachment = world.current_attachment().0.ok_or_else(|| {
            InteropError::string(
                "Cannot add an observer outside of a script callback, as it needs a script to run its callback on".to_owned(),
            )
        })?;
        let event = match event.into_left() {
            Ok(event) => event,
            Err(script_event) => {
                return world
                    .add_script_event_observer(script_event, callback, attachment)
                    .map(V);
            }
        };
        world
            .add_script_observer(
                rust_type_id(ctxt.schema()?, event)?,
                components.unwrap_or_default(),
                entities
                    .unwrap_or_default()
                    .into_iter()
                    .map(V::into_inner)
                    .collect(),
                callback,
                attachment,
            )
            .map(V)
    }

    /// Registers a new script event.
    ///
    /// Script events carry an arbitrary payload, and can be observed with `add_observer` and triggered with `trigger_event`.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `namespace`: The script namespace to register the event in, it must start with `script.`, i.e. `script.my_game`.
    /// * `name`: The name of the event, unique within the namespace.
    /// * `allow_existing`: If true, returns the already registered event with this name instead of failing. Defaults to false.
    /// Returns:
    /// * `registration`: The handle of the new event.
    fn register_new_event(
        ctxt: FunctionCallContext,
        namespace: String,
        name: String,
        allow_existing: Option<bool>,
    ) -> Result<ScriptEventType, InteropError> {
        profiling::function_scope!("register_new_event");
        let world = ctxt.world()?;
        world.register_script_event(&namespace, &name, allow_existing.unwrap_or(false))
    }

    /// Registers a new system set, which script systems can be put in and ordered against.
    ///
    /// The set is removed from its namespace when the script unloads, registering it again (i.e. after a reload) gives the same set.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `namespace`: The script namespace to register the set in, it must start with `script.`, i.e. `script.my_game`.
    /// * `name`: The name of the set, unique within the namespace. The set can later be found as `import_namespace(namespace).name`.
    /// * `allow_existing`: If true, returns the already registered set with this name instead of failing. Defaults to false.
    /// Returns:
    /// * `set`: The new system set.
    fn register_new_system_set(
        ctxt: FunctionCallContext,
        namespace: String,
        name: String,
        allow_existing: Option<bool>,
    ) -> Result<V<ReflectSystemSet>, InteropError> {
        profiling::function_scope!("register_new_system_set");
        let world = ctxt.world()?;
        let owner = world.current_attachment().0.ok_or_else(|| {
            InteropError::str("Cannot register a system set outside of a script callback, the set belongs to the script")
        })?;
        world
            .register_script_system_set(&namespace, &name, allow_existing.unwrap_or(false), owner)
            .map(V)
    }

    /// Retrieves a system set by its full name, i.e. `transform.TransformSystems.Propagate` for a set of the game,
    /// or `script.my_game.ai` for a set registered by a script.
    ///
    /// The sets of the game are also members of their namespace, i.e. `import_namespace("transform.TransformSystems").Propagate`.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `name`: The full name of the system set.
    /// Returns:
    /// * `set`: The system set with the given name, if it exists.
    fn get_system_set_by_name(
        ctxt: FunctionCallContext,
        name: String,
    ) -> Result<Option<V<ReflectSystemSet>>, InteropError> {
        profiling::function_scope!("get_system_set_by_name");
        Ok(ctxt.world()?.get_system_set_by_name(&name).map(V))
    }

    /// Triggers an observer-style event: either a Rust event type with `#[reflect(Event)]`, or an event registered with `register_new_event`.
    ///
    /// Observers run immediately, and the commands they queue are applied before this function returns.
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `event`: The type of the event, or the script event.
    /// * `value`: The event value, e.g. built with `construct`, for Rust events. Any value (or nothing) for script events, which is passed to the observers.
    /// Returns:
    /// * `result`: Nothing if the event was triggered successfully.
    fn trigger_event(
        ctxt: FunctionCallContext,
        event: UnionV<TypeIndex, ScriptEventType>,
        value: Option<ScriptValue>,
    ) -> Result<(), InteropError> {
        profiling::function_scope!("trigger_event");
        let world = ctxt.world()?;
        match event.into_left() {
            Ok(event_type) => match value {
                Some(value) => {
                    let type_id = rust_type_id(ctxt.schema()?, event_type)?;
                    let value = ctxt.boxed(type_id, &value)?;
                    world.trigger_event(type_id, value)
                }
                None => Err(InteropError::string(format!(
                    "triggering the event `{}` needs an event value, i.e. built with `construct`",
                    type_info_of(&ctxt, event_type)?
                        .type_path_table()
                        .short_path()
                ))),
            },
            Err(script_event) => {
                world.trigger_script_event(script_event, value.unwrap_or(ScriptValue::Unit))
            }
        }
    }

    /// Writes a buffered message. The message type must be registered and have `#[reflect(Message)]`.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `registration`: The type of the message.
    /// * `message`: The message value, e.g. built with `construct`.
    /// Returns:
    /// * `result`: Nothing if the message was written successfully.
    fn write_message(
        ctxt: FunctionCallContext,
        registration: TypeIndex,
        message: ScriptValue,
    ) -> Result<(), InteropError> {
        profiling::function_scope!("write_message");
        let world = ctxt.world()?;
        let type_id = rust_type_id(ctxt.schema()?, registration)?;
        let message = ctxt.boxed(type_id, &message)?;
        world.write_message(type_id, message)
    }

    /// Adds the default value of the given component to the entity.
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `entity`: The entity to add the component to.
    /// * `registration`: The component to add.
    /// Returns:
    /// * `result`: Nothing if the component was added successfully.
    fn add_default_component(
        ctxt: FunctionCallContext,
        entity: V<Entity>,
        registration: ComponentType,
    ) -> Result<(), InteropError> {
        profiling::function_scope!("add_default_component");
        let world = ctxt.world()?;
        world.add_default_component(*entity, registration)
    }

    /// Spawns a new entity and returns it
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// Returns:
    /// * `entity`: The newly spawned entity
    fn spawn(ctxt: FunctionCallContext) -> Result<V<Entity>, InteropError> {
        profiling::function_scope!("spawn");
        let world = ctxt.world()?;
        Ok(V(world.spawn()?))
    }

    /// Inserts the given component value into the provided entity
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `entity`: The entity to insert the component into.
    /// * `registration`: The component registration of the component to insert.
    /// * `value`: The value of the component to insert. Can be constructed using `construct`
    /// Returns:
    /// * `result`: Nothing if the component was inserted successfully.
    fn insert_component(
        ctxt: FunctionCallContext,
        entity: V<Entity>,
        registration: TypeOf<ComponentType, A>,
        value: ValueOf<A, ScriptValue>,
    ) -> Result<(), InteropError> {
        profiling::function_scope!("insert_component");
        let world = ctxt.world()?;
        let registration = registration.into_inner();
        let value = ctxt.boxed(registration.type_id(), &value)?;
        world.insert_component(*entity, registration, value)
    }

    /// Inserts the given bundle value into the provided entity, all of its components at once.
    ///
    /// The bundle type must be registered in rust with `#[reflect(Bundle)]`.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `entity`: The entity to insert the bundle into.
    /// * `registration`: The bundle registration of the bundle to insert.
    /// * `value`: The value of the bundle to insert. Can be constructed like any other value, i.e. using `construct` or the type's `new` function.
    /// Returns:
    /// * `result`: Nothing if the bundle was inserted successfully.
    fn insert_bundle(
        ctxt: FunctionCallContext,
        entity: V<Entity>,
        registration: BundleType,
        value: ScriptValue,
    ) -> Result<(), InteropError> {
        profiling::function_scope!("insert_bundle");
        let world = ctxt.world()?;
        let value = ctxt.boxed(registration.type_id(), &value)?;
        world.insert_bundle(*entity, registration, value)
    }

    /// Spawns a new entity with the given bundle value and returns it.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `registration`: The bundle registration of the bundle to insert.
    /// * `value`: The value of the bundle to insert.
    /// Returns:
    /// * `entity`: The newly spawned entity
    fn spawn_bundle(
        ctxt: FunctionCallContext,
        registration: BundleType,
        value: ScriptValue,
    ) -> Result<V<Entity>, InteropError> {
        profiling::function_scope!("spawn_bundle");
        let world = ctxt.world()?;
        let value = ctxt.boxed(registration.type_id(), &value)?;
        Ok(V(world.spawn_bundle(registration, value)?))
    }

    /// Inserts the given children entities into the provided parent entity.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `entity`: The parent entity to receive children
    /// * `index`: The index to insert the children at
    /// * `children`: The children entities to insert
    /// Returns:
    /// * `result`: Nothing if the children were inserted successfully.
    fn insert_children(
        ctxt: FunctionCallContext,
        entity: V<Entity>,
        index: usize,
        children: Vec<V<Entity>>,
    ) -> Result<(), InteropError> {
        profiling::function_scope!("insert_children");
        let world = ctxt.world()?;
        let index = if ctxt.convert_to_0_indexed() {
            index.saturating_sub(1)
        } else {
            index
        };
        world.insert_children(
            *entity,
            index,
            &children.into_iter().map(|v| *v).collect::<Vec<_>>(),
        )
    }

    /// Pushes the given children entities into the provided parent entity.
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `entity`: The parent entity to receive children
    /// * `children`: The children entities to push
    /// Returns:
    /// * `result`: Nothing if the children were pushed successfully.
    fn push_children(
        ctxt: FunctionCallContext,
        entity: V<Entity>,
        children: Vec<V<Entity>>,
    ) -> Result<(), InteropError> {
        profiling::function_scope!("push_children");
        let world = ctxt.world()?;
        world.push_children(
            *entity,
            &children.into_iter().map(|v| *v).collect::<Vec<_>>(),
        )
    }

    /// Retrieves the children of the given entity.
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `entity`: The entity to retrieve the children of.
    /// Returns:
    /// * `children`: The children of the entity.
    fn get_children(
        ctxt: FunctionCallContext,
        entity: V<Entity>,
    ) -> Result<Vec<V<Entity>>, InteropError> {
        profiling::function_scope!("get_children");
        let world = ctxt.world()?;
        let children = world.get_children(*entity)?;
        Ok(children.into_iter().map(V).collect::<Vec<_>>())
    }

    /// Retrieves the parent of the given entity.
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `entity`: The entity to retrieve the parent of.
    /// Returns:
    /// * `parent`: The parent of the entity
    fn get_parent(
        ctxt: FunctionCallContext,
        entity: V<Entity>,
    ) -> Result<Option<V<Entity>>, InteropError> {
        profiling::function_scope!("get_parent");
        let world = ctxt.world()?;
        let parent = world.get_parent(*entity)?;
        Ok(parent.map(V))
    }

    /// Despawns the given entity.
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `entity`: The entity to despawn.
    fn despawn(ctxt: FunctionCallContext, entity: V<Entity>) -> Result<(), InteropError> {
        profiling::function_scope!("despawn");
        let world = ctxt.world()?;
        world.despawn(*entity)
    }

    /// Despawn the descendants of the given entity.
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `entity`: The entity to despawn the descendants of.
    /// Returns:
    /// * `result`: Nothing if the descendants were despawned successfully.
    fn despawn_descendants(
        ctxt: FunctionCallContext,
        entity: V<Entity>,
    ) -> Result<(), InteropError> {
        profiling::function_scope!("despawn_descendants");
        let world = ctxt.world()?;
        world.despawn_descendants(*entity)
    }

    /// Despawns the entity and all its descendants.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `entity`: The entity to despawn recursively.
    /// Returns:
    /// * `result`: Nothing if the entity and its descendants were despawned successfully.
    fn despawn_recursive(ctxt: FunctionCallContext, entity: V<Entity>) -> Result<(), InteropError> {
        profiling::function_scope!("despawn_recursive");
        let world = ctxt.world()?;
        world.despawn_recursive(*entity)
    }

    /// Checks if the given entity exists.
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `entity`: The entity to check.
    /// Returns:
    /// * `has_entity`: Whether the entity exists.
    fn has_entity(ctxt: FunctionCallContext, e: V<Entity>) -> Result<bool, InteropError> {
        profiling::function_scope!("has_entity");
        let world = ctxt.world()?;
        world.has_entity(*e)
    }

    /// Creates a new `ScriptQueryBuilder` which can be used to query the ECS.
    ///
    /// Returns:
    /// * `query`: The new query builder.
    fn query() -> Result<V<ScriptQueryBuilder>, InteropError> {
        profiling::function_scope!("query");
        let query_builder = ScriptQueryBuilder::default();
        Ok(V(query_builder))
    }

    /// Adds the given system to the world.
    ///
    /// Arguments:
    /// * `schedule`: The schedule to add the system to.
    /// * `builder`: The system builder specifying the system and its dependencies.
    /// Returns:
    /// * `system`: The system that was added.
    fn add_system(
        ctxt: FunctionCallContext,
        #[allow(unused_variables)] schedule: V<ReflectSchedule>,
        #[allow(unused_variables)] builder: V<ScriptSystemBuilder>,
    ) -> Result<V<ReflectSystem>, InteropError> {
        profiling::function_scope!("add_system");
        let _world = ctxt.world()?;
        let _system = match ctxt.frame().language() {
            #[cfg(feature = "lua_bindings")]
            bevy_mod_scripting_asset::Language::Lua => _world
                .add_system::<bevy_mod_scripting_lua::LuaScriptingPlugin>(
                &schedule,
                builder.into_inner(),
            )?,
            #[cfg(feature = "rune_bindings")]
            bevy_mod_scripting_asset::Language::Rune => {
                _world.add_system::<bevy_mod_scripting_rune::RuneScriptingPlugin>(
                    &schedule,
                    builder.into_inner(),
                )?
            }
            language => {
                return Err(InteropError::unsupported_operation(
                    None,
                    None,
                    format!("creating a system in {language} scripting language"),
                ));
            }
        };
        #[allow(unreachable_code)]
        Ok(V(_system))
    }

    /// Quits the program.
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// Returns:
    /// * `result`: Nothing if the program was exited successfully.
    fn exit(ctxt: FunctionCallContext) -> Result<(), InteropError> {
        profiling::function_scope!("exit");
        let world = ctxt.world()?;
        world.exit()
    }

    /// Registers a new component type with the world.
    ///
    /// The component will behave like any other native component for all intents and purposes.
    /// The type that will be instantiated to back this component will be `DynamicComponent` which contains just one field:
    /// - `data`
    ///
    /// This field can be set to any value and modified freely.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `namespace`: The script namespace to register the component in, it must start with `script.`, i.e. `script.my_game`. Scripts cannot add to other namespaces.
    /// * `name`: The name of the component type, unique within the namespace. The component can later be found as `import_namespace(namespace).name`.
    /// * `allow_existing`: If true, returns the registration of the already registered component with this name instead of failing. Defaults to false.
    /// Returns:
    /// * `registration`: The registration of the new component type if successful.
    fn register_new_component(
        ctxt: FunctionCallContext,
        namespace: String,
        name: String,
        allow_existing: Option<bool>,
    ) -> Result<ComponentType, InteropError> {
        profiling::function_scope!("register_new_component");
        let world = ctxt.world()?;
        world.register_script_component(&namespace, &name, allow_existing.unwrap_or(false))
    }
}

/// Functions on every value: `v:clone()`, `v:display()`
pub enum ValueFunctions {}

/// Functions on every enum value: `v:variant()`
pub enum EnumFunctions {}

/// Functions on every list, array, map and set: `v:len()`, `v:iter()`
pub enum ContainerFunctions {}

/// Functions on every list: `v:push(x)`
pub enum ListFunctions {}

/// Functions on every map: `v:map_get(k)`
pub enum MapFunctions {}

/// Functions on every variant: `Shape.Rect.variant_name()`
pub enum VariantFunctions {}

/// What `debug` shows of a reference: what it's rooted in, the root's type by name, and the steps from it.
struct DebugReference<'a> {
    base: bevy_mod_scripting_display::WithTypeInfo<'a, bevy_mod_scripting_bindings::ReflectBase>,
    root_type: &'static str,
    steps: Vec<&'a dyn std::fmt::Debug>,
}

impl std::fmt::Debug for DebugReference<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReflectReference")
            .field("base", &self.base)
            .field("root_type", &self.root_type)
            .field("steps", &self.steps)
            .finish()
    }
}

/// Whether the type is a list or an array.
fn is_list(registration: &TypeRegistration) -> bool {
    matches!(
        registration.type_info(),
        TypeInfo::List(_) | TypeInfo::Array(_)
    )
}

/// Whether the type is a map.
fn is_map(registration: &TypeRegistration) -> bool {
    matches!(registration.type_info(), TypeInfo::Map(_))
}

/// Whether the type is a list, an array, a map or a set.
fn is_container(registration: &TypeRegistration) -> bool {
    is_list(registration)
        || matches!(
            registration.type_info(),
            TypeInfo::Map(_) | TypeInfo::Set(_)
        )
}

/// Functions on every value: `v:clone()`, `v:display()`
#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "value_functions",
    on_values
)]
impl ValueFunctions {
    /// Whether two values are equal, compared through reflection.
    ///
    /// This is what `==` uses for types which don't define their own equality.
    /// Values of different types, and values which can't be compared, are not equal.
    /// An enum value is equal to an enum variant, i.e. `MyEnum.Variant`, if it is in that variant.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `reference`: The value to compare.
    /// * `other`: The value to compare with.
    /// Returns:
    /// * `equal`: Whether the values are equal.
    fn eq(
        ctxt: FunctionCallContext,
        reference: ReflectReference,
        other: ScriptValue,
    ) -> Result<bool, InteropError> {
        profiling::function_scope!("eq");
        let other = match other {
            ScriptValue::Reference(other) => other,
            ScriptValue::Variant(type_index, variant_index) => {
                return value_is_variant(
                    ctxt,
                    &reference,
                    EnumVariantRef {
                        type_index,
                        variant_index,
                    },
                );
            }
            _ => return Ok(false),
        };
        let other = copied_value(ctxt.frame(), &other)?;
        with_reflect(ctxt.frame(), &reference, |value| {
            Ok(value.reflect_partial_eq(other.as_ref()).unwrap_or(false))
        })
    }

    /// Creates an independent copy of the value, so that changing one doesn't change the other.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `reference`: The value to copy.
    /// Returns:
    /// * `copy`: The copy.
    fn clone(
        ctxt: FunctionCallContext,
        reference: ReflectReference,
    ) -> Result<ReflectReference, InteropError> {
        profiling::function_scope!("clone");
        ctxt.allocate(copied_value(ctxt.frame(), &reference)?)
    }

    /// Displays this reference and its contents if possible.
    ///
    /// This is useful for debugging and logging.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `reference`: The reference to display.
    /// Returns:
    /// * `display`: The display string.
    fn display(
        ctxt: FunctionCallContext,
        reference: ReflectReference,
    ) -> Result<String, InteropError> {
        profiling::function_scope!("display");
        let world = ctxt.world()?;
        with_reflect(ctxt.frame(), &reference, |value| {
            Ok(format!(
                "{:?}",
                bevy_mod_scripting_display::PrintReflectAsDebug::new_with_opt_info(
                    value,
                    Some(&world)
                )
            ))
        })
    }

    /// Displays a debug representation of this reference.
    ///
    /// This is useful for debugging and logging.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `reference`: The reference to display.
    /// Returns:
    /// * `display`: The display string.
    fn debug(
        ctxt: FunctionCallContext,
        reference: ReflectReference,
    ) -> Result<String, InteropError> {
        profiling::function_scope!("debug");
        let world = ctxt.world()?;
        let root_type = type_info_of(&ctxt, reference.place().root_type())?.type_path();
        let steps = (reference.place().segments().iter())
            .map(|segment| &segment.step as &dyn std::fmt::Debug)
            .collect();
        Ok(format!(
            "{:#?}",
            DebugReference {
                base: bevy_mod_scripting_display::WithTypeInfo::new_with_info(
                    reference.base(),
                    &world
                ),
                root_type,
                steps,
            }
        ))
    }

    /// Lists the functions available on the reference, with their signatures.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `reference`: The reference to list the functions of.
    /// Returns:
    /// * `functions`: The functions available on the reference.
    fn functions(
        ctxt: FunctionCallContext,
        reference: ReflectReference,
    ) -> Result<Vec<FunctionSummary>, InteropError> {
        profiling::function_scope!("functions");
        let world = ctxt.world()?;
        let script_schema = world.script_schema()?;
        let on = LookupOn::Value(reference.place().end_type());
        Ok(members_on(&script_schema, on)
            .filter_map(|(_, member)| match member {
                ScriptMember::Function(id) => script_schema.functions.get(id),
                _ => None,
            })
            .map(FunctionSummary::from)
            .collect())
    }
}

/// Functions on every value about the variant it's in, nothing for values that aren't enums: `v:variant()`
#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "enum_functions",
    on_values
)]
impl EnumFunctions {
    /// The variant the value is in, if it's an enum.
    ///
    /// This can be compared to `MyEnum.Variant` to check which variant a value is in.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `reference`: The value.
    /// Returns:
    /// * `variant`: The variant it's in, if the value is an enum.
    fn variant(
        ctxt: FunctionCallContext,
        reference: ReflectReference,
    ) -> Result<Option<EnumVariantRef>, InteropError> {
        profiling::function_scope!("variant");
        let schema = ctxt.schema()?;
        with_reflect(ctxt.frame(), &reference, |value| {
            Ok(value
                .get_represented_type_info()
                .and_then(|info| schema.type_index_of(info.type_id()))
                .and_then(|type_index| EnumVariantRef::from_value(type_index, value)))
        })
    }

    /// If this type is an enum, will return the name of the variant it represents on the type.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `reference`: The reference to get the variant name of.
    /// Returns:
    /// * `variant_name`: The name of the variant, if the reference is an enum.
    fn variant_name(
        ctxt: FunctionCallContext,
        reference: ReflectReference,
    ) -> Result<Option<String>, InteropError> {
        profiling::function_scope!("variant_name");
        with_reflect(ctxt.frame(), &reference, |value| {
            Ok(match value.reflect_ref() {
                ReflectRef::Enum(value) => Some(value.variant_name().to_owned()),
                _ => None,
            })
        })
    }
}

/// Functions on every map: `v:map_get(k)`
#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "map_functions",
    on_values(applies_if = is_map)
)]
impl MapFunctions {
    /// Gets and clones the value under the specified key if the underlying type is a map type.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `reference`: The reference to index into.
    /// * `key`: The key to index with.
    /// Returns:
    /// * `value`: The value at the key, if the reference is a map.
    fn map_get(
        ctxt: FunctionCallContext,
        reference: ReflectReference,
        key: ScriptValue,
    ) -> Result<Option<ReflectReference>, InteropError> {
        profiling::function_scope!("map_get");
        let key = container_key(ctxt, &reference, &key)?;
        let value = with_reflect(ctxt.frame(), &reference, |value| {
            value
                .try_map_get(key.as_ref())?
                .map(owned_value)
                .transpose()
        })?;
        value.map(|value| ctxt.allocate(value)).transpose()
    }
}

/// Functions on every list: `v:push(x)`
#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "list_functions",
    on_values(applies_if = is_list)
)]
impl ListFunctions {
    /// Pushes the value into the reference, if the reference is an appropriate container type.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `reference`: The reference to push the value into.
    /// * `value`: The value to push.
    /// Returns:
    /// * `result`: Nothing if the value was pushed successfully.
    fn push(
        ctxt: FunctionCallContext,
        reference: ReflectReference,
        value: ScriptValue,
    ) -> Result<(), InteropError> {
        profiling::function_scope!("push");
        let element_type_id = container_type_ids(ctxt, &reference)?.1.ok_or_else(|| {
            InteropError::str("Could not get element type id. Are you trying to insert elements into a type that's not a list?")
        })?;
        let value = ctxt.boxed(element_type_id, &value)?;
        with_reflect_mut(ctxt.frame(), &reference, |target| {
            target.try_push_boxed(value)
        })
    }

    /// Pops the value from the reference, if the reference is an appropriate container type.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `reference`: The reference to pop the value from.
    /// Returns:
    /// * `value`: The value that was popped, if the reference supports popping.
    fn pop(
        ctxt: FunctionCallContext,
        reference: ReflectReference,
    ) -> Result<ReflectReference, InteropError> {
        profiling::function_scope!("pop");
        let popped = with_reflect_mut(ctxt.frame(), &reference, |target| target.try_pop_boxed())?;
        ctxt.allocate(popped)
    }
}

/// Functions on every list, array, map and set: `v:len()`, `v:iter()`
#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "container_functions",
    on_values(applies_if = is_container)
)]
impl ContainerFunctions {
    /// Inserts the value into the reference at the specified index, if the reference is an appropriate container type.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `reference`: The reference to insert the value into.
    /// * `key`: The index to insert the value at.
    /// * `value`: The value to insert.
    /// Returns:
    /// * `result`: Nothing if the value was inserted successfully.
    fn insert(
        ctxt: FunctionCallContext,
        reference: ReflectReference,
        key: ScriptValue,
        value: ScriptValue,
    ) -> Result<(), InteropError> {
        profiling::function_scope!("insert");
        let key = container_key(ctxt, &reference, &key)?;
        let element_type_id = container_type_ids(ctxt, &reference)?.1.ok_or_else(|| {
            InteropError::str("Could not get element type id. Are you trying to insert elements into a type that's not a map?")
        })?;
        let value = ctxt.boxed(element_type_id, &value)?;
        with_reflect_mut(ctxt.frame(), &reference, |target| {
            target.try_insert_boxed(key, value)
        })
    }

    /// Clears the container, if the reference is an appropriate container type.
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `reference`: The reference to clear.
    /// Returns:
    /// * `result`: Nothing if the reference was cleared
    fn clear(ctxt: FunctionCallContext, reference: ReflectReference) -> Result<(), InteropError> {
        profiling::function_scope!("clear");
        with_reflect_mut(ctxt.frame(), &reference, |target| target.try_clear())
    }

    /// Retrieves the length of the reference, if the reference is an appropriate container type.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `reference`: The reference to get the length of.
    /// Returns:
    /// * `len`: The length of the reference, if the reference is a container.
    fn len(
        ctxt: FunctionCallContext,
        reference: ReflectReference,
    ) -> Result<Option<usize>, InteropError> {
        profiling::function_scope!("len");
        with_reflect(ctxt.frame(), &reference, |value| Ok(container_len(value)))
    }

    /// Removes the value at the specified key from the reference, if the reference is an appropriate container type.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `reference`: The reference to remove the value from.
    /// * `key`: The key to remove the value at.
    /// Returns:
    /// * `result`: The removed value if any
    fn remove(
        ctxt: FunctionCallContext,
        reference: ReflectReference,
        key: ScriptValue,
    ) -> Result<Option<ReflectReference>, InteropError> {
        profiling::function_scope!("remove");
        let key = container_key(ctxt, &reference, &key)?;
        let removed = with_reflect_mut(ctxt.frame(), &reference, |target| {
            target.try_remove_boxed(key)
        })?;
        removed.map(|removed| ctxt.allocate(removed)).transpose()
    }

    /// Iterates over the reference, if the reference is an appropriate container type.
    ///
    /// Returns an "next" iterator function, returning a reference to each element of lists and sets, and the key
    /// and a reference to the value of each entry of maps.
    ///
    /// The iterator function should be called until it returns `nil` to signal the end of the iteration.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `reference`: The reference to iterate over.
    /// Returns:
    /// * `iter`: The iterator function.
    fn iter(
        ctxt: FunctionCallContext,
        reference: ReflectReference,
    ) -> Result<Arc<dyn Callable>, InteropError> {
        profiling::function_scope!("iter");
        // the keys are taken now, elements added while iterating are not visited
        let (keys, is_map) = with_reflect(ctxt.frame(), &reference, |value| {
            let element_key = |key: &dyn PartialReflect| {
                owned_value(key).map(|key| ElementKey::Key(Arc::from(key)))
            };
            Ok(match value.reflect_ref() {
                ReflectRef::List(list) => {
                    ((0..list.len()).map(ElementKey::Position).collect(), false)
                }
                ReflectRef::Array(array) => {
                    ((0..array.len()).map(ElementKey::Position).collect(), false)
                }
                ReflectRef::Map(map) => (
                    map.iter()
                        .map(|(key, _)| element_key(key))
                        .collect::<Result<VecDeque<_>, _>>()?,
                    true,
                ),
                ReflectRef::Set(set) => (
                    set.iter()
                        .map(element_key)
                        .collect::<Result<VecDeque<_>, _>>()?,
                    false,
                ),
                _ => {
                    return Err(InteropError::str(
                        "only lists, arrays, maps and sets can be iterated over",
                    ));
                }
            })
        })?;
        let state = Mutex::new((reference, keys));
        let next = (move |ctxt: FunctionCallContext| -> Result<ScriptValue, InteropError> {
            let mut state = state
                .lock()
                .map_err(|_| InteropError::str("the iterator panicked before"))?;
            let Some(key) = state.1.pop_front() else {
                return Ok(ScriptValue::Unit);
            };
            let mut element = state.0.clone();
            element.element(ctxt.schema()?, key.clone())?;
            // as indexing gives them: values for value types, references otherwise
            Ok(match key {
                ElementKey::Key(key) if is_map => ScriptValue::Tuple(vec![
                    ctxt.to_script_value(ctxt.allocate(owned_value(key.as_ref())?)?)?,
                    ctxt.to_script_value(element)?,
                ]),
                _ => ctxt.to_script_value(element)?,
            })
        })
        .into_callable();
        next.resolve(ctxt.schema()?)?;
        Ok(next)
    }
}

/// Functions on every variant: `Shape.Rect.variant_name()`
#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "variant_functions",
    on_variants
)]
impl VariantFunctions {
    /// Retrieves the name of the variant.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `variant`: The variant.
    /// Returns:
    /// * `variant_name`: The name of the variant.
    fn variant_name(
        ctxt: FunctionCallContext,
        variant: EnumVariantRef,
    ) -> Result<String, InteropError> {
        profiling::function_scope!("variant_name");
        variant.variant_name(&ctxt).map(str::to_owned)
    }

    /// Checks whether two variants are the same variant of the same enum, or whether a value is in this variant.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `variant`: The variant.
    /// * `other`: The variant or value to compare with.
    /// Returns:
    /// * `equal`: Whether the other value is the same variant.
    fn eq(
        ctxt: FunctionCallContext,
        variant: EnumVariantRef,
        other: ScriptValue,
    ) -> Result<bool, InteropError> {
        profiling::function_scope!("eq");
        match other {
            ScriptValue::Variant(type_index, variant_index) => Ok(EnumVariantRef {
                type_index,
                variant_index,
            } == variant),
            ScriptValue::Reference(other) => value_is_variant(ctxt, &other, variant),
            _ => Ok(false),
        }
    }
}

/// Functions on every type: `Transform.type_name()`
pub enum TypeFunctions {}

/// Functions on every type: `Transform.type_name()`
#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "type_functions",
    on_types
)]
impl TypeFunctions {
    /// Retrieves the full path of the type, i.e. `bevy_transform::components::transform::Transform`.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `ty`: The type.
    /// Returns:
    /// * `type_name`: The full path of the type.
    fn type_name(ctxt: FunctionCallContext, ty: TypeIndex) -> Result<&'static str, InteropError> {
        profiling::function_scope!("type_name");
        Ok(type_info_of(&ctxt, ty)?.type_path())
    }

    /// Retrieves the short name of the type, i.e. `Transform`.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `ty`: The type.
    /// Returns:
    /// * `short_name`: The short name of the type.
    fn short_name(ctxt: FunctionCallContext, ty: TypeIndex) -> Result<&'static str, InteropError> {
        profiling::function_scope!("short_name");
        Ok(type_info_of(&ctxt, ty)?.type_path_table().short_path())
    }

    /// Retrieves the script namespace of the type, by default the name of the crate defining it.
    /// Types in the root namespace have the empty string as namespace.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `ty`: The type.
    /// Returns:
    /// * `namespace`: The namespace of the type.
    fn namespace(ctxt: FunctionCallContext, ty: TypeIndex) -> Result<String, InteropError> {
        profiling::function_scope!("namespace");
        let type_id = rust_type_id(ctxt.schema()?, ty)?;
        let world = ctxt.world()?;
        let registry = world.type_registry();
        let registry = registry.read();
        let registration = registry
            .get(type_id)
            .ok_or_else(|| InteropError::str("the type is not registered"))?;
        Ok(type_namespace(registration).to_owned())
    }
}

/// The components registered by scripts are values (Rust types are their own), with the same functions as types.
#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "component_type_functions",
    core,
    namespace = "bms"
)]
impl ComponentType {
    /// Retrieves the full path of the component, i.e. `script.game.Enemy`.
    ///
    /// Arguments:
    /// * `component`: The component registered by a script.
    /// Returns:
    /// * `type_name`: The full path of the component.
    fn type_name(component: R<ComponentType>) -> String {
        profiling::function_scope!("type_name");
        component.script_path().unwrap_or_default().to_owned()
    }

    /// Retrieves the name of the component within its namespace, i.e. `Enemy`.
    ///
    /// Arguments:
    /// * `component`: The component registered by a script.
    /// Returns:
    /// * `short_name`: The name of the component.
    fn short_name(component: R<ComponentType>) -> String {
        profiling::function_scope!("short_name");
        let path = component.script_path().unwrap_or_default();
        path.rsplit_once('.')
            .map_or(path, |(_, name)| name)
            .to_owned()
    }

    /// Retrieves the script namespace the component was registered in, i.e. `script.game`.
    ///
    /// Arguments:
    /// * `component`: The component registered by a script.
    /// Returns:
    /// * `namespace`: The namespace of the component.
    fn namespace(component: R<ComponentType>) -> String {
        profiling::function_scope!("namespace");
        let path = component.script_path().unwrap_or_default();
        path.rsplit_once('.')
            .map_or("", |(namespace, _)| namespace)
            .to_owned()
    }
}

#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "script_event_type_functions",
    core,
    namespace = "bms"
)]
impl ScriptEventType {
    /// Retrieves the full path of the event, i.e. `script.game.Hit`.
    ///
    /// Arguments:
    /// * `event`: The script event.
    /// Returns:
    /// * `type_name`: The full path of the event.
    fn type_name(event: R<ScriptEventType>) -> String {
        profiling::function_scope!("type_name");
        event.name.to_string()
    }

    /// Retrieves the name of the event within its namespace, i.e. `Hit` for `script.game.Hit`.
    ///
    /// Arguments:
    /// * `event`: The script event.
    /// Returns:
    /// * `short_name`: The name of the event.
    fn short_name(event: R<ScriptEventType>) -> String {
        profiling::function_scope!("short_name");
        event.short_name().to_owned()
    }

    /// Retrieves the script namespace the event was registered in, i.e. `script.game` for `script.game.Hit`.
    ///
    /// Arguments:
    /// * `event`: The script event.
    /// Returns:
    /// * `namespace`: The namespace of the event.
    fn namespace(event: R<ScriptEventType>) -> String {
        profiling::function_scope!("namespace");
        event.namespace().to_owned()
    }
}

#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "script_query_builder_functions",
    core,
    namespace = "bms"
)]
impl ScriptQueryBuilder {
    /// Adds a component to be retrieved by the query
    ///
    /// Arguments:
    /// * `query`: The query to add the component to
    /// * `component`: The component to add
    /// Returns:
    /// * `query`: The query with the component added
    fn component(query: V<ScriptQueryBuilder>, components: ComponentType) -> V<ScriptQueryBuilder> {
        profiling::function_scope!("component");
        let mut builder = query.into_inner();
        builder.component(components);
        V(builder)
    }

    /// Adds a component to be retrieved by the query, which can only be read.
    ///
    /// Script systems reading a component can run in parallel with each other, unlike ones writing it.
    ///
    /// Arguments:
    /// * `query`: The query to add the component to
    /// * `component`: The component to add
    /// Returns:
    /// * `query`: The query with the component added
    fn component_read(
        query: V<ScriptQueryBuilder>,
        component: ComponentType,
    ) -> V<ScriptQueryBuilder> {
        profiling::function_scope!("component_read");
        let mut builder = query.into_inner();
        builder.component_read(component);
        V(builder)
    }

    /// Adds a component to be retrieved by the query, which entities don't need to have, it is nil for those which don't.
    ///
    /// Arguments:
    /// * `query`: The query to add the component to
    /// * `component`: The component to add
    /// Returns:
    /// * `query`: The query with the component added
    fn optional(query: V<ScriptQueryBuilder>, component: ComponentType) -> V<ScriptQueryBuilder> {
        profiling::function_scope!("optional");
        let mut builder = query.into_inner();
        builder.optional(component);
        V(builder)
    }

    /// Like `optional`, but the component can only be read.
    ///
    /// Arguments:
    /// * `query`: The query to add the component to
    /// * `component`: The component to add
    /// Returns:
    /// * `query`: The query with the component added
    fn optional_read(
        query: V<ScriptQueryBuilder>,
        component: ComponentType,
    ) -> V<ScriptQueryBuilder> {
        profiling::function_scope!("optional_read");
        let mut builder = query.into_inner();
        builder.optional_read(component);
        V(builder)
    }

    /// Only matches entities whose component was added since the system last ran (outside of systems: since the last update).
    /// This component will NOT be retrieved.
    ///
    /// Arguments:
    /// * `query`: The query to add the filter to
    /// * `component`: The component to filter by
    /// Returns:
    /// * `query`: The query with the filter added
    fn added(query: V<ScriptQueryBuilder>, component: ComponentType) -> V<ScriptQueryBuilder> {
        profiling::function_scope!("added");
        let mut builder = query.into_inner();
        builder.added_component(component);
        V(builder)
    }

    /// Only matches entities whose component was changed since the system last ran (outside of systems: since the last update).
    /// This component will NOT be retrieved.
    ///
    /// Arguments:
    /// * `query`: The query to add the filter to
    /// * `component`: The component to filter by
    /// Returns:
    /// * `query`: The query with the filter added
    fn changed(query: V<ScriptQueryBuilder>, component: ComponentType) -> V<ScriptQueryBuilder> {
        profiling::function_scope!("changed");
        let mut builder = query.into_inner();
        builder.changed_component(component);
        V(builder)
    }

    /// Adds a component to filter the query by. This component will NOT be retrieved.
    ///
    /// Arguments:
    /// * `query`: The query to add the component to
    /// * `component`: The component to filter by
    /// Returns:
    /// * `query`: The query with the component added
    fn with(query: V<ScriptQueryBuilder>, with: ComponentType) -> V<ScriptQueryBuilder> {
        profiling::function_scope!("with");
        let mut builder = query.into_inner();
        builder.with_component(with);
        V(builder)
    }

    /// Adds a component to filter the query by. This component will NOT be retrieved.
    ///
    /// Arguments:
    /// * `query`: The query to add the component to
    /// * `component`: The component to filter by
    /// Returns:
    /// * `query`: The query with the component added
    fn without(query: V<ScriptQueryBuilder>, without: ComponentType) -> V<ScriptQueryBuilder> {
        profiling::function_scope!("without");
        let mut builder = query.into_inner();
        builder.without_component(without);
        V(builder)
    }

    /// Builds the query and retrieves the entities and component references.
    ///
    /// Each result is a list of the entity followed by the components in the order they were added to the query,
    /// i.e. `local entity, a, b = result[1], result[2], result[3]` in Lua, absent optional components are nil.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `query`: The query to build.
    /// Returns:
    /// * `result`: The entities and component references that match the query.
    fn build(
        ctxt: FunctionCallContext,
        query: V<ScriptQueryBuilder>,
    ) -> Result<Vec<ScriptQueryRow>, InteropError> {
        profiling::function_scope!("build");
        let world = ctxt.world()?;
        Ok(world.query_lazily(&query)?.rows(true).collect())
    }

    /// Builds the query and iterates its results without making a list or a table for them: each call of the returned
    /// function returns the entity and the components of the next result, in the order they were added to the query
    /// (absent optional components are nil), and nothing once there are none.
    ///
    /// In Lua: `for entity, a, b in world.query():component(A):component(B):iter() do ... end`.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `query`: The query to build.
    /// Returns:
    /// * `next`: The function returning the next result.
    fn iter(
        ctxt: FunctionCallContext,
        query: V<ScriptQueryBuilder>,
    ) -> Result<FunctionOf<(), Option<ScriptQueryRow>>, InteropError> {
        profiling::function_scope!("iter");
        next_row(ctxt, ctxt.world()?.query_lazily(&query)?)
    }
}

#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "system_query_functions",
    core
)]
impl SystemQuery {
    /// Iterates the results, from the first one each time this is called: each call of the returned function returns the
    /// entity and the components of the next result, in the order they were added to the query (absent optional components
    /// are nil), and nothing once there are none.
    ///
    /// In Lua: `for entity, a, b in query:iter() do ... end`.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `query`: The query a script system received.
    /// Returns:
    /// * `next`: The function returning the next result.
    fn iter(
        ctxt: FunctionCallContext,
        query: V<SystemQuery>,
    ) -> Result<FunctionOf<(), Option<ScriptQueryRow>>, InteropError> {
        profiling::function_scope!("iter");
        next_row(ctxt, query.into_inner())
    }
}

/// The function returning the next result of `query` with each call.
fn next_row(
    ctxt: FunctionCallContext,
    query: SystemQuery,
) -> Result<FunctionOf<(), Option<ScriptQueryRow>>, InteropError> {
    let index = AtomicUsize::new(0);
    let next = (move || query.row(index.fetch_add(1, Ordering::Relaxed), false)).into_callable();
    next.resolve(ctxt.schema()?)?;
    Ok(FunctionOf::new(next))
}

#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "reflect_schedule_functions",
    core
)]
impl ReflectSchedule {
    /// Retrieves all the systems in the schedule.
    ///
    /// Arguments:
    /// * `schedule`: The schedule to retrieve the systems from.
    /// Returns:
    /// * `systems`: The systems in the schedule.
    fn systems(
        ctxt: FunctionCallContext,
        schedule: R<ReflectSchedule>,
    ) -> Result<Vec<V<ReflectSystem>>, InteropError> {
        profiling::function_scope!("systems");
        let world = ctxt.world()?;
        let systems = world.systems(&schedule);
        Ok(systems?.into_iter().map(Into::into).collect())
    }

    /// Retrieves the system with the given name in the schedule
    ///
    /// Arguments:
    /// * `schedule`: The schedule to retrieve the system from.
    /// * `name`: The identifier or full path of the system to retrieve.
    /// Returns:
    /// * `system`: The system with the given name, if it exists.
    fn get_system_by_name(
        ctxt: FunctionCallContext,
        schedule: R<ReflectSchedule>,
        name: String,
    ) -> Result<Option<V<ReflectSystem>>, InteropError> {
        profiling::function_scope!("system_by_name");
        let world = ctxt.world()?;
        let systems = world.systems(&schedule)?;
        let index = systems
            .iter()
            .position(|s| s.identifier() == name || s.path() == name)
            .or_else(|| systems.iter().position(|s| s.path().contains(&name)));
        Ok(index
            .and_then(|index| systems.into_iter().nth(index))
            .map(Into::into))
    }

    /// Renders the schedule as a dot graph string.
    ///
    /// Useful for debugging scheduling.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context
    /// * `schedule`: The schedule to render.
    /// Returns:
    /// * `dot`: The dot graph string.
    fn render_dot(
        ctxt: FunctionCallContext,
        schedule: R<ReflectSchedule>,
    ) -> Result<String, InteropError> {
        profiling::function_scope!("render_dot");
        let world = ctxt.world()?;
        world.with_resource(|schedules: &Schedules| {
            let schedule = schedules
                .get(*schedule.label())
                .ok_or_else(|| InteropError::missing_schedule(schedule.identifier()))?;
            let mut graph = bevy_system_reflection::schedule_to_reflect_graph(schedule);
            graph.absorb_type_system_sets();
            graph.sort();
            let graph = bevy_system_reflection::reflect_graph_to_dot(graph);
            Ok(graph)
        })?
    }
}

#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "reflect_system_functions",
    core
)]
impl ReflectSystem {
    /// Retrieves the identifier of the system
    /// Arguments:
    /// * `system`: The system to retrieve the identifier from.
    /// Returns:
    /// * `identifier`: The identifier of the system, e.g. `my_system`
    fn identifier(system: R<ReflectSystem>) -> String {
        profiling::function_scope!("identifier");
        system.identifier().to_string()
    }

    /// Retrieves the full path of the system
    /// Arguments:
    /// * `system`: The system to retrieve the path from.
    /// Returns:
    /// * `path`: The full path of the system, e.g. `my_crate::systems::my_system<T>`
    fn path(system: R<ReflectSystem>) -> String {
        profiling::function_scope!("path");
        system.path().to_string()
    }
}

#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "reflect_system_set_functions",
    core
)]
impl ReflectSystemSet {
    /// Retrieves the name of the system set
    /// Arguments:
    /// * `set`: The system set to retrieve the name from.
    /// Returns:
    /// * `name`: The debug name of the set, e.g. `TransformSystems::Propagate` or `ScriptNamedSet("script.my_game.ai")`
    fn name(set: R<ReflectSystemSet>) -> String {
        profiling::function_scope!("name");
        set.debug().to_owned()
    }
}

/// The set scripts put systems in and order them against, set nodes of schedule graphs have none.
fn usable_system_set(set: &ReflectSystemSet) -> Result<InternedSystemSet, InteropError> {
    set.set().ok_or_else(|| {
        InteropError::string(format!(
            "the system set `{}` is a node of a schedule graph, systems cannot be ordered against it, find the set with `get_system_set_by_name` instead",
            set.debug()
        ))
    })
}

#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "script_system_builder_functions",
    core,
    namespace = "bms"
)]
impl ScriptSystemBuilder {
    /// Adds a query to the system builder.
    ///
    /// Arguments:
    /// * `builder`: The system builder to add the query to.
    /// * `query`: The query to add.
    /// Returns:
    /// * `builder`: The system builder with the query added.
    fn query(
        builder: V<ScriptSystemBuilder>,
        query: V<ScriptQueryBuilder>,
    ) -> Result<V<ScriptSystemBuilder>, InteropError> {
        profiling::function_scope!("query");
        let mut builder = builder.into_inner();
        builder.query(query.into_inner());
        Ok(builder.into())
    }

    /// Requests the system have access to the given resource. The resource will be added to the
    /// list of arguments of the callback in the order they're provided.
    /// Arguments:
    /// * `builder`: The system builder to add the resource to.
    /// * `resource`: The resource to add.
    /// Returns:
    /// * `builder`: The system builder with the resource added.
    fn resource(builder: V<ScriptSystemBuilder>, resource: ResourceType) -> V<ScriptSystemBuilder> {
        profiling::function_scope!("resource");
        let mut builder = builder.into_inner();
        builder.resource(resource);
        builder.into()
    }

    /// Requests the system have read only access to the given resource. The resource will be added to the
    /// list of arguments of the callback in the order they're provided.
    ///
    /// Script systems reading a resource can run in parallel with each other, unlike ones writing it.
    /// Arguments:
    /// * `builder`: The system builder to add the resource to.
    /// * `resource`: The resource to add.
    /// Returns:
    /// * `builder`: The system builder with the resource added.
    fn resource_read(
        builder: V<ScriptSystemBuilder>,
        resource: ResourceType,
    ) -> V<ScriptSystemBuilder> {
        profiling::function_scope!("resource_read");
        let mut builder = builder.into_inner();
        builder.resource_read(resource);
        builder.into()
    }

    /// Specifies the system is to run exclusively, meaning it can access anything, but will not run in parallel with other systems.
    /// Arguments:
    /// * `builder`: The system builder to make exclusive.
    /// Returns:
    /// * `builder`: The system builder that is now exclusive.
    fn exclusive(builder: V<ScriptSystemBuilder>) -> V<ScriptSystemBuilder> {
        profiling::function_scope!("exclusive");
        let mut builder = builder.into_inner();
        builder.exclusive(true);
        builder.into()
    }

    /// Specifies the system is to run *after* the given system
    ///
    /// Note: this is an experimental feature, and the ordering might not work correctly for script initialized systems
    ///
    /// Arguments:
    /// * `builder`: The system builder to add the dependency to.
    /// * `system`: The system to run after.
    /// Returns:
    /// * `builder`: The system builder with the dependency added.
    fn after(builder: V<ScriptSystemBuilder>, system: V<ReflectSystem>) -> V<ScriptSystemBuilder> {
        profiling::function_scope!("after");
        let mut builder = builder.into_inner();
        builder.after_system(system.into_inner());
        V(builder)
    }

    /// Specifies the system is to run *before* the given system.
    ///
    /// Note: this is an experimental feature, and the ordering might not work correctly for script initialized systems
    ///
    /// Arguments:
    /// * `builder`: The system builder to add the dependency to.
    /// * `system`: The system to run before.
    /// Returns:
    /// * `builder`: The system builder with the dependency added.
    fn before(builder: V<ScriptSystemBuilder>, system: V<ReflectSystem>) -> V<ScriptSystemBuilder> {
        profiling::function_scope!("before");
        let mut builder = builder.into_inner();
        builder.before_system(system.into_inner());
        V(builder)
    }

    /// Specifies the system is to run *before* the script system with the given callback label of the given script.
    /// That system must have been added before this one.
    ///
    /// Arguments:
    /// * `builder`: The system builder to add the dependency to.
    /// * `label`: The callback label of the other script system.
    /// * `attachment`: The script the other script system belongs to.
    /// Returns:
    /// * `builder`: The system builder with the dependency added.
    fn before_script_system(
        builder: V<ScriptSystemBuilder>,
        label: String,
        attachment: V<ScriptAttachment>,
    ) -> V<ScriptSystemBuilder> {
        profiling::function_scope!("before_script_system");
        let mut builder = builder.into_inner();
        builder.before_script_system(label.into(), attachment.into_inner());
        V(builder)
    }

    /// Specifies the system is to run *after* the script system with the given callback label of the given script.
    /// That system must have been added before this one.
    ///
    /// Arguments:
    /// * `builder`: The system builder to add the dependency to.
    /// * `label`: The callback label of the other script system.
    /// * `attachment`: The script the other script system belongs to.
    /// Returns:
    /// * `builder`: The system builder with the dependency added.
    fn after_script_system(
        builder: V<ScriptSystemBuilder>,
        label: String,
        attachment: V<ScriptAttachment>,
    ) -> V<ScriptSystemBuilder> {
        profiling::function_scope!("after_script_system");
        let mut builder = builder.into_inner();
        builder.after_script_system(label.into(), attachment.into_inner());
        V(builder)
    }

    /// Specifies the system is to run *before* the given set.
    /// Sets are registered by scripts with `register_new_system_set`, game sets are found with `get_system_set_by_name`.
    ///
    /// Arguments:
    /// * `builder`: The system builder to add the dependency to.
    /// * `set`: The system set.
    /// Returns:
    /// * `builder`: The system builder with the dependency added.
    fn before_set(
        builder: V<ScriptSystemBuilder>,
        set: R<ReflectSystemSet>,
    ) -> Result<V<ScriptSystemBuilder>, InteropError> {
        profiling::function_scope!("before_set");
        let mut builder = builder.into_inner();
        builder.before_set(usable_system_set(&set)?);
        Ok(V(builder))
    }

    /// Specifies the system is to run *after* the given set.
    /// Sets are registered by scripts with `register_new_system_set`, game sets are found with `get_system_set_by_name`.
    ///
    /// Arguments:
    /// * `builder`: The system builder to add the dependency to.
    /// * `set`: The system set.
    /// Returns:
    /// * `builder`: The system builder with the dependency added.
    fn after_set(
        builder: V<ScriptSystemBuilder>,
        set: R<ReflectSystemSet>,
    ) -> Result<V<ScriptSystemBuilder>, InteropError> {
        profiling::function_scope!("after_set");
        let mut builder = builder.into_inner();
        builder.after_set(usable_system_set(&set)?);
        Ok(V(builder))
    }

    /// Puts the system in the given set, ordering the set orders the system.
    /// Sets are registered by scripts with `register_new_system_set`, game sets are found with `get_system_set_by_name`.
    ///
    /// Arguments:
    /// * `builder`: The system builder to put in the set.
    /// * `set`: The system set.
    /// Returns:
    /// * `builder`: The system builder in the set.
    fn in_set(
        builder: V<ScriptSystemBuilder>,
        set: R<ReflectSystemSet>,
    ) -> Result<V<ScriptSystemBuilder>, InteropError> {
        profiling::function_scope!("in_set");
        let mut builder = builder.into_inner();
        builder.in_set(usable_system_set(&set)?);
        Ok(V(builder))
    }

    /// Only runs the system if the condition holds, see `bms.conditions`. All conditions must hold for the system to run.
    ///
    /// Conditions are evaluated without calling into the script.
    ///
    /// Arguments:
    /// * `builder`: The system builder to add the condition to.
    /// * `condition`: The condition.
    /// Returns:
    /// * `builder`: The system builder with the condition added.
    fn run_if(
        builder: V<ScriptSystemBuilder>,
        condition: V<ScriptRunCondition>,
    ) -> V<ScriptSystemBuilder> {
        profiling::function_scope!("run_if");
        let mut builder = builder.into_inner();
        builder.run_if(condition.into_inner());
        V(builder)
    }
}

#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "script_attachment_functions",
    core,
    namespace = "bms"
)]
impl ScriptAttachment {
    /// Creates a new script attachment descriptor from a script asset.
    ///  
    /// Arguments:
    /// * `script`: The script asset to create the attachment from.
    /// Returns:    
    /// * `attachment`: The new script attachment.
    pub fn new_static_script(
        script: V<Handle<ScriptAsset>>,
    ) -> Result<V<ScriptAttachment>, InteropError> {
        profiling::function_scope!("new_static_script");
        Ok(V(ScriptAttachment::StaticScript(script.into_inner())))
    }

    /// Creates a new script attachment descriptor for an entity attached script.
    ///
    /// Arguments:
    /// * `entity`: The entity to attach the script to.
    /// * `script`: The script asset to attach to the entity.
    /// Returns:
    /// * `attachment`: The new script attachment for the entity.
    pub fn new_entity_script(
        entity: V<Entity>,
        script: V<Handle<ScriptAsset>>,
    ) -> Result<V<ScriptAttachment>, InteropError> {
        profiling::function_scope!("new_entity_script");
        Ok(V(ScriptAttachment::EntityScript(
            *entity,
            script.into_inner(),
        )))
    }
}

#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "recipients_functions",
    core,
    namespace = "bms"
)]
impl Recipients {
    /// Targets every loaded script, once per script even if scripts share a context.
    ///
    /// Returns:
    /// * `recipients`: The recipients.
    fn all_scripts() -> V<Recipients> {
        V(Recipients::AllScripts)
    }

    /// Targets every loaded context once, i.e. scripts sharing a context only run the callback once.
    ///
    /// Returns:
    /// * `recipients`: The recipients.
    fn all_contexts() -> V<Recipients> {
        V(Recipients::AllContexts)
    }

    /// Targets a single static script.
    ///
    /// Arguments:
    /// * `script`: The script asset.
    /// Returns:
    /// * `recipients`: The recipients.
    fn static_script(script: V<Handle<ScriptAsset>>) -> V<Recipients> {
        V(Recipients::StaticScript(script.into_inner()))
    }

    /// Targets a single script attached to an entity.
    ///
    /// Arguments:
    /// * `entity`: The entity the script is attached to.
    /// * `script`: The script asset.
    /// Returns:
    /// * `recipients`: The recipients.
    fn entity_script(entity: V<Entity>, script: V<Handle<ScriptAsset>>) -> V<Recipients> {
        V(Recipients::ScriptEntity(script.into_inner(), *entity))
    }
}

#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "script_handle_functions",
    core
)]
impl Handle<ScriptAsset> {
    /// Retrieves the path of the script asset if present.
    /// Assets can be unloaded, and as such if the given handle is no longer active, this will return `None`.
    ///
    /// Arguments:
    /// * `handle`: The handle to the script asset.
    /// Returns:
    /// * `path`: The asset path of the script asset.
    fn asset_path(ctxt: FunctionCallContext, handle: R<Handle<ScriptAsset>>) -> Option<String> {
        profiling::function_scope!("path");
        handle.path().map(|p| p.to_string()).or_else(|| {
            ctxt.world().ok().and_then(|w| {
                w.with_resource(|asset_server: &AssetServer| {
                    asset_server.get_path(&*handle).map(|p| p.to_string())
                })
                .ok()
                .flatten()
            })
        })
    }
}

/// The functions of BMS which don't belong to a type, i.e. `import_namespace("bms").log_info("hi")`
pub enum BmsFunctions {}

/// The functions of BMS which don't belong to a type, i.e. `import_namespace("bms").log_info("hi")`
#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "bms_namespace_functions",
    in_namespace = "bms"
)]
impl BmsFunctions {
    /// The entity the running script is attached to, or nil if it isn't attached to one.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// Returns:
    /// * `entity`: The entity, or nil.
    fn current_entity(ctxt: FunctionCallContext) -> Result<Option<V<Entity>>, InteropError> {
        Ok(ctxt
            .world()?
            .current_attachment()
            .0
            .and_then(|attachment| attachment.entity())
            .map(V))
    }

    /// The asset handle of the running script, or nil outside of a script callback.
    ///
    /// If the asset is ever unloaded, the handle will be less useful.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// Returns:
    /// * `script`: The handle, or nil.
    fn current_script(
        ctxt: FunctionCallContext,
    ) -> Result<Option<V<Handle<ScriptAsset>>>, InteropError> {
        Ok(ctxt
            .world()?
            .current_attachment()
            .0
            .map(|attachment| V(attachment.script())))
    }

    /// Attempts to construct the given type, given an arbitrary map of values.
    ///
    /// Unlike `Type.new`, this works for every type, including ones with a `new` function of their own.
    /// Missing fields are filled in from the type's default, then from the defaults of the fields' types, as for `Type.new`.
    ///
    /// Arguments:
    /// * `registration`: The type to construct.
    /// * `payload`: The values to use to construct the type, keyed by field name or index, or a list of the fields in order.
    /// Returns:
    /// * `reference`: The constructed type.
    fn construct(
        ctxt: FunctionCallContext,
        registration: TypeOf<TypeIndex, A>,
        payload: BoundFields,
    ) -> Result<ValueOf<A>, InteropError> {
        construct_reference(
            ctxt,
            type_info_of(&ctxt, registration.into_inner())?,
            None,
            payload.0,
            ctxt.convert_to_0_indexed(),
        )
        .map(ValueOf::new)
    }

    /// Creates a new script system builder, which can be used to add new systems to the world.
    ///
    /// Arguments:
    /// * `callback`: The function name in the script this system should call when run.
    /// * `attachment`: The script attachment to use for the system. This is the attachment that will be used for the system's callback.
    /// Returns:
    /// * `builder`: The system builder
    fn system_builder(
        callback: String,
        attachment: V<ScriptAttachment>,
    ) -> Result<V<ScriptSystemBuilder>, InteropError> {
        Ok(ScriptSystemBuilder::new(callback.into(), attachment.into_inner()).into())
    }

    /// Runs a callback on other scripts immediately, and returns what it returned.
    ///
    /// For example `run_script_callback("take_damage", ScriptAttachment.new_entity_script(enemy, script), 10)`
    /// calls `take_damage(10)` in that script before this function returns.
    ///
    /// The target is either a single script attachment, returning that callback's value,
    /// or [`Recipients`], returning a list with the value of each script which ran the callback.
    /// Errors of the callbacks are raised in the calling script, for recipients only after all of them ran.
    ///
    /// Callbacks cannot run immediately in a script whose context is busy, i.e. the calling script itself,
    /// scripts sharing its context (depending on the context policy), or scripts further up the current chain of callbacks.
    /// Use `queue_script_callback` for those. It is also unavailable in script systems running in parallel with other systems.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `label`: The name of the callback to run.
    /// * `target`: The script attachment or recipients to run the callback on.
    /// * `args`: The arguments to pass to the callback.
    /// Returns:
    /// * `result`: The value returned by the callback, or a list of the values returned by each recipient.
    fn run_script_callback(
        ctxt: FunctionCallContext,
        label: String,
        target: UnionV<V<ScriptAttachment>, V<Recipients>>,
        args: Rest<ScriptValue>,
    ) -> Result<ScriptValue, InteropError> {
        profiling::function_scope!("run_script_callback");
        let world = ctxt.world()?;
        if !world.is_exclusive() {
            return Err(InteropError::string(format!(
                "Cannot run callback `{label}` immediately from a script system running in parallel with other systems, \
                as another system might be running the target script at the same time. \
                Use `queue_script_callback` instead, or make the system exclusive."
            )));
        }
        let runners = world.script_callback_runners().clone();
        let args = args.0;

        match target.into_left() {
            Ok(attachment) => {
                let attachment = attachment.into_inner();
                let recipients = Recipients::from(attachment.clone());
                runners
                    .run(world, &recipients, &label, args)?
                    .into_iter()
                    .next()
                    .map(|(_, result)| result)
                    .unwrap_or_else(|| {
                        Err(InteropError::string(format!(
                            "Cannot run callback `{label}` on script {attachment}: no such script is loaded"
                        )))
                    })
            }
            Err(recipients) => {
                let results = runners.run(world, &recipients.into_inner(), &label, args)?;
                let mut values = Vec::with_capacity(results.len());
                let mut first_error = None;
                for (_, result) in results {
                    match result {
                        Ok(value) => values.push(value),
                        Err(err) => {
                            first_error.get_or_insert(err);
                        }
                    }
                }
                match first_error {
                    Some(err) => Err(err),
                    None => Ok(ScriptValue::List(values)),
                }
            }
        }
    }

    /// Queues a callback to run on other scripts as soon as the current callback finishes, in the same frame.
    ///
    /// Unlike `run_script_callback`, this works for any script, including the calling script itself and scripts sharing its context.
    /// Queued callbacks run in the order they were queued, and their errors are reported as script errors instead of being raised here.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `label`: The name of the callback to run.
    /// * `target`: The script attachment or recipients to run the callback on.
    /// * `args`: The arguments to pass to the callback.
    /// Returns:
    /// * `result`: Nothing if the callback was queued.
    fn queue_script_callback(
        ctxt: FunctionCallContext,
        label: String,
        target: UnionV<V<ScriptAttachment>, V<Recipients>>,
        args: Rest<ScriptValue>,
    ) -> Result<(), InteropError> {
        profiling::function_scope!("queue_script_callback");
        let recipients = match target.into_left() {
            Ok(attachment) => Recipients::from(attachment.into_inner()),
            Err(recipients) => recipients.into_inner(),
        };
        ctxt.world()?
            .script_callback_runners()
            .queue(QueuedScriptCallback {
                recipients,
                label,
                args: args.0,
            });
        Ok(())
    }

    /// Unpacks, a list of values, into many separate values.
    ///
    /// Arguments:
    /// * `values`: The list of values to uncurry
    /// Returns:
    /// * `tuple`: The tuple of all values provided
    fn unpack_args(values: Vec<ScriptValue>) -> ScriptValue {
        ScriptValue::Tuple(values)
    }

    /// Packs, a variable amount of values, into a single list.
    ///
    /// Arguments:
    /// * `tuple`: The tuple of values to curry
    /// Returns:
    /// * `values`: The list of values destructured from the tuple
    fn pack_args(tuple: Rest<ScriptValue>) -> Vec<ScriptValue> {
        tuple.0
    }

    /// Logs a `Information` level message to the console
    /// Arguments:
    /// * `message`: the message to log
    fn log_info(message: String) {
        bevy_log::info!(message)
    }

    /// Logs a `Warning` level message to the console
    /// Arguments:
    /// * `message`: the message to log
    fn log_warn(message: String) {
        bevy_log::warn!(message)
    }

    /// Logs a `Error` level message to the console
    /// Arguments:
    /// * `message`: the message to log
    fn log_error(message: String) {
        bevy_log::error!(message)
    }

    /// Logs a `Debug` level message to the console
    /// Arguments:
    /// * `message`: the message to log
    fn log_debug(message: String) {
        bevy_log::debug!(message)
    }

    /// Logs a `Trace` level message to the console
    /// Arguments:
    /// * `message`: the message to log
    fn log_trace(message: String) {
        bevy_log::trace!(message)
    }
}

/// Run conditions for script systems, `bms.conditions` in scripts, see `run_if` on the system builder.
#[script_bindings(
    remote,
    bms_bindings_path = "bevy_mod_scripting_bindings",
    name = "script_run_condition_functions",
    core,
    namespace = "bms"
)]
impl ScriptRunCondition {
    /// Holds if the resource exists.
    ///
    /// Arguments:
    /// * `resource`: The resource.
    /// Returns:
    /// * `condition`: The condition.
    fn resource_exists(resource: ResourceType) -> V<ScriptRunCondition> {
        V(ScriptRunCondition::ResourceExists(resource))
    }

    /// Holds if the resource changed since the system last ran, doesn't hold if it doesn't exist.
    ///
    /// Arguments:
    /// * `resource`: The resource.
    /// Returns:
    /// * `condition`: The condition.
    fn resource_changed(resource: ResourceType) -> V<ScriptRunCondition> {
        V(ScriptRunCondition::ResourceChanged(resource))
    }

    /// Holds if the resource was added since the system last ran.
    ///
    /// Arguments:
    /// * `resource`: The resource.
    /// Returns:
    /// * `condition`: The condition.
    fn resource_added(resource: ResourceType) -> V<ScriptRunCondition> {
        V(ScriptRunCondition::ResourceAdded(resource))
    }

    /// Holds if any entity has the component.
    ///
    /// Arguments:
    /// * `component`: The component.
    /// Returns:
    /// * `condition`: The condition.
    fn any_with_component(component: ComponentType) -> V<ScriptRunCondition> {
        V(ScriptRunCondition::AnyWithComponent(component))
    }

    /// Holds once every given amount of seconds, measured with `Time`.
    ///
    /// Arguments:
    /// * `seconds`: The interval in seconds.
    /// Returns:
    /// * `condition`: The condition.
    fn on_timer(seconds: f64) -> Result<V<ScriptRunCondition>, InteropError> {
        let duration = std::time::Duration::try_from_secs_f64(seconds)
            .map_err(|e| InteropError::string(format!("invalid timer interval {seconds}: {e}")))?;
        Ok(V(ScriptRunCondition::OnTimer(duration)))
    }

    /// Holds the first time it is evaluated only.
    ///
    /// Returns:
    /// * `condition`: The condition.
    fn run_once() -> V<ScriptRunCondition> {
        V(ScriptRunCondition::RunOnce)
    }

    /// Holds if the condition doesn't hold. Named `not_` as `not` is a keyword in Lua.
    ///
    /// Arguments:
    /// * `condition`: The condition.
    /// Returns:
    /// * `condition`: The negated condition.
    fn not_(condition: V<ScriptRunCondition>) -> V<ScriptRunCondition> {
        V(ScriptRunCondition::Not(Box::new(condition.into_inner())))
    }

    /// Holds if both conditions hold, the second one is only evaluated if the first one holds.
    ///
    /// Arguments:
    /// * `a`: The first condition.
    /// * `b`: The second condition.
    /// Returns:
    /// * `condition`: The combined condition.
    fn and_(a: V<ScriptRunCondition>, b: V<ScriptRunCondition>) -> V<ScriptRunCondition> {
        V(ScriptRunCondition::And(
            Box::new(a.into_inner()),
            Box::new(b.into_inner()),
        ))
    }

    /// Holds if either condition holds, the second one is only evaluated if the first one doesn't hold.
    ///
    /// Arguments:
    /// * `a`: The first condition.
    /// * `b`: The second condition.
    /// Returns:
    /// * `condition`: The combined condition.
    fn or_(a: V<ScriptRunCondition>, b: V<ScriptRunCondition>) -> V<ScriptRunCondition> {
        V(ScriptRunCondition::Or(
            Box::new(a.into_inner()),
            Box::new(b.into_inner()),
        ))
    }
}

pub fn register_core_functions(app: &mut App) {
    let world = app.world_mut();
    // we don't exclude from compilation here,
    // since these are much smaller and still useful if not included initially
    // perhaps people might want to include some but not all of these

    if cfg!(feature = "core_functions") {
        register_world_functions(world);

        register_value_functions(world);
        register_enum_functions(world);
        register_map_functions(world);
        register_list_functions(world);
        register_container_functions(world);
        register_variant_functions(world);

        register_type_functions(world);
        register_component_type_functions(world);
        register_script_event_type_functions(world);

        register_script_query_builder_functions(world);

        register_system_query_functions(world);

        register_reflect_schedule_functions(world);
        register_reflect_system_functions(world);
        register_reflect_system_set_functions(world);
        // values the runtime hands out, not made with the functions shared by all types, i.e. `new`
        {
            let registry = world.resource::<AppTypeRegistry>().clone();
            let mut registry = registry.write();
            registry.register_type_data::<ReflectSchedule, ReflectNoConstructor>();
            registry.register_type_data::<ReflectSystem, ReflectNoConstructor>();
            registry.register_type_data::<ReflectSystemSet, ReflectNoConstructor>();
        }
        register_script_system_builder_functions(world);
        register_script_run_condition_functions(world);
        // the conditions are static functions of the condition type, i.e. `bms.conditions.run_once()`
        world
            .get_resource_or_init::<AppScriptNamespaceMembers>()
            .clone()
            .write()
            .register_value(
                "bms",
                "conditions",
                NamespaceValue {
                    maker: Arc::new(|ctxt: FunctionCallContext| {
                        ctxt.schema()?
                            .type_index_of(TypeId::of::<ScriptRunCondition>())
                            .map(ScriptValue::Type)
                            .ok_or(InteropError::NoTypeTable("ScriptRunCondition"))
                    }),
                    type_information: ScriptTypeDescriptor::TypeOf(
                        ScriptRunCondition::type_info(),
                        Box::new(ScriptTypeDescriptor::Type),
                    ),
                },
            );

        register_script_attachment_functions(world);
        register_recipients_functions(world);

        register_script_handle_functions(world);

        register_bms_namespace_functions(world);
    }
}

/// Whether the value behind `reference` is a value of the variant's enum, in that variant.
fn value_is_variant(
    ctxt: FunctionCallContext,
    reference: &ReflectReference,
    variant: EnumVariantRef,
) -> Result<bool, InteropError> {
    let enum_type = variant.type_id(ctxt.schema()?)?;
    with_reflect(ctxt.frame(), reference, |value| {
        Ok(value
            .get_represented_type_info()
            .is_some_and(|info| info.type_id() == enum_type)
            && EnumVariantRef::from_value(variant.type_index, value) == Some(variant))
    })
}

/// An owned copy of `value`: a clone, or a dynamic copy for types which can't be cloned.
fn owned_value(value: &dyn PartialReflect) -> Result<Box<dyn PartialReflect>, InteropError> {
    value
        .reflect_clone()
        .map(|value| value.into_partial_reflect())
        .or_else(|_| value.to_dynamic())
        .map_err(|error| InteropError::Custom(Box::new(error)))
}

/// The key and element types of the container behind `reference`.
fn container_type_ids(
    ctxt: FunctionCallContext,
    reference: &ReflectReference,
) -> Result<(Option<TypeId>, Option<TypeId>), InteropError> {
    with_reflect(ctxt.frame(), reference, |value| {
        Ok((value.key_type_id(), value.element_type_id()))
    })
}

/// `key` as a key of the container behind `reference`: a 0-based position in a list or array, or a map's key.
fn container_key(
    ctxt: FunctionCallContext,
    reference: &ReflectReference,
    key: &ScriptValue,
) -> Result<Box<dyn PartialReflect>, InteropError> {
    let is_list = with_reflect(ctxt.frame(), reference, |value| {
        Ok(matches!(
            value.reflect_ref(),
            ReflectRef::List(_) | ReflectRef::Array(_)
        ))
    })?;
    if is_list {
        return Ok(Box::new(ctxt.position(key)?));
    }
    let key_type_id = container_type_ids(ctxt, reference)?.0.ok_or_else(|| {
        InteropError::str(
            "Could not get key type id. Are you trying to index into a type that's not a map?",
        )
    })?;
    ctxt.boxed(key_type_id, key)
}

/// The length of a container, `None` for other values.
fn container_len(value: &dyn PartialReflect) -> Option<usize> {
    match value.reflect_ref() {
        ReflectRef::List(list) => Some(list.len()),
        ReflectRef::Array(array) => Some(array.len()),
        ReflectRef::Map(map) => Some(map.len()),
        ReflectRef::Set(set) => Some(set.len()),
        _ => None,
    }
}
