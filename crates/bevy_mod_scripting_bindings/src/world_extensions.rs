//!
//! Implementations of [`WorldExtensions`] trait on the world guard.

use super::{
    AppScriptCallbackRunners, AppScriptComponentRegistry, BundleType, ComponentType,
    ReferenceError, ReflectReference, ResourceType, ScriptValue, TypeIndex, UnionV,
    function::ScriptSchema, schedule::AppScheduleRegistry,
};
use crate::{
    DynamicComponent, DynamicComponentInfo, SCRIPT_NAMESPACE_PREFIX, ScriptEvent, ScriptEventType,
    ScriptNamedSet, ScriptQueryBuilder, ScriptQueryResult, ScriptSystemSetRegistry,
    error::InteropError, reflection_extensions::PartialReflectExt, script_path,
    validate_script_namespace_and_name,
};
use ::{
    bevy_ecs::{
        entity::Entity,
        reflect::{ReflectEvent, ReflectFromWorld, ReflectMessage},
        world::World,
    },
    bevy_reflect::{PartialReflect, std_traits::ReflectDefault},
};
use bevy_app::AppExit;
use bevy_ecs::schedule::SystemSet;
use bevy_ecs::{
    component::{Component, ComponentCloneBehavior, ComponentDescriptor, Mutable},
    hierarchy::{ChildOf, Children},
    observer::{Observer, On},
    resource::Resource,
    system::Commands,
    world::{CommandQueue, DeferredWorld, Mut},
};
use bevy_mod_scripting_script::{Recipients, ScriptAttachment};
use bevy_mod_scripting_world::{CachedRegistry, RegistryCache, WorldAccessGuard, WorldGuard};
use bevy_reflect::{Reflect, TypeData};
use bevy_system_reflection::{ReflectSchedule, ReflectSystemSet};
use std::{
    alloc::Layout,
    any::TypeId,
    cell::{Ref, RefCell},
    collections::VecDeque,
    mem::needs_drop,
    rc::Rc,
};

/// A type found by its name: a Rust type, or a component registered by a script, see
/// [`WorldExtensions::get_type_by_name`].
pub type TypeByName = UnionV<TypeIndex, ComponentType>;

/// Functional extensions to the [`WorldGuard`]
pub trait WorldExtensions {
    /// Spawns a new empty entity and returns its ID.
    fn spawn(&self) -> Result<Entity, InteropError>;

    /// Despawns the given entity (also removes its Children component).
    fn despawn(&self, entity: Entity) -> Result<(), InteropError>;

    /// Despawns the entity and all of its descendants.
    fn despawn_recursive(&self, parent: Entity) -> Result<(), InteropError>;

    /// Despawns only the descendants of the given entity.
    fn despawn_descendants(&self, parent: Entity) -> Result<(), InteropError>;

    /// Checks whether the entity exists and is valid.
    fn has_entity(&self, entity: Entity) -> Result<bool, InteropError>;

    /// Runs a query and returns matching entities and component references.
    fn query(&self, query: ScriptQueryBuilder)
    -> Result<VecDeque<ScriptQueryResult>, InteropError>;

    /// Inserts a component value (possibly dynamic) into an entity.
    fn insert_component(
        &self,
        entity: Entity,
        component: ComponentType,
        value: Box<dyn PartialReflect>,
    ) -> Result<(), InteropError>;

    /// Adds a default-constructed component to an entity.
    fn add_default_component(
        &self,
        entity: Entity,
        component: ComponentType,
    ) -> Result<(), InteropError>;

    /// Removes a component from an entity.
    fn remove_component(
        &self,
        entity: Entity,
        component: ComponentType,
    ) -> Result<(), InteropError>;

    /// Retrieves a component reference from an entity if present.
    fn get_component(
        &self,
        entity: Entity,
        component: ComponentType,
    ) -> Result<Option<ReflectReference>, InteropError>;

    /// Checks if an entity contains a specific component.
    fn has_component(&self, entity: Entity, component: ComponentType)
    -> Result<bool, InteropError>;

    /// Inserts a bundle value into an entity.
    fn insert_bundle(
        &self,
        entity: Entity,
        bundle: BundleType,
        value: Box<dyn PartialReflect>,
    ) -> Result<(), InteropError>;

    /// Spawns a new entity with the given bundle value and returns its ID.
    fn spawn_bundle(
        &self,
        bundle: BundleType,
        value: Box<dyn PartialReflect>,
    ) -> Result<Entity, InteropError>;

    /// Executes a closure with access to a component (if present).
    fn with_component<C: Component, O, F: FnOnce(Option<&C>) -> O>(
        &self,
        entity: Entity,
        f: F,
    ) -> Result<O, InteropError>;

    /// Executes a closure with mutable access to a component (if present).
    fn with_component_mut<C: Component<Mutability = Mutable>, O, F: FnOnce(Option<Mut<C>>) -> O>(
        &self,
        entity: Entity,
        f: F,
    ) -> Result<O, InteropError>;

    /// Retrieves a resource reference if it exists.
    fn get_resource(
        &self,
        resource: ResourceType,
    ) -> Result<Option<ReflectReference>, InteropError>;

    /// Removes a resource from the world.
    fn remove_resource(&self, resource: ResourceType) -> Result<(), InteropError>;

    /// Checks if a resource exists.
    fn has_resource(&self, resource: ResourceType) -> Result<bool, InteropError>;

    /// Executes a closure with shared access to a resource.
    fn with_resource<R: Resource, O, F: FnOnce(&R) -> O>(&self, f: F) -> Result<O, InteropError>;

    /// Executes a closure with mutable access to a resource.
    fn with_resource_mut<R: Resource<Mutability = Mutable>, O, F: FnOnce(Mut<R>) -> O>(
        &self,
        f: F,
    ) -> Result<O, InteropError>;

    /// Triggers a reflected [`bevy_ecs::event::Event`] (observer style) on the world, using the type's [`ReflectEvent`] type data.
    ///
    /// Observers run synchronously with exclusive world access, this fails if any other access is currently held.
    fn trigger_event(
        &self,
        event_type: TypeId,
        event: Box<dyn PartialReflect>,
    ) -> Result<(), InteropError>;

    /// Exports the callback `label` of the script `owner` as the function `name` of a script namespace (which must start with `script.`).
    ///
    /// The function can then be called by any script through `import_namespace(namespace).name`, in any language, see [`Self::call_script_export`].
    /// Exporting the same name again from the same script replaces it, from a different script it is an error.
    fn register_script_export(
        &self,
        namespace: &str,
        name: &str,
        label: String,
        owner: ScriptAttachment,
    ) -> Result<(), InteropError>;

    /// Calls the exported function with the given full path (i.e. `script.game.spawn_enemy`) in the script that exported it,
    /// by running its callback through the callback runners.
    ///
    /// Fails if the export does not exist (anymore), if the owning script is not loaded, or if its context is busy running another callback.
    fn call_script_export(
        &self,
        path: &str,
        args: Vec<ScriptValue>,
    ) -> Result<ScriptValue, InteropError>;

    /// Registers a script event, and returns a handle to it.
    ///
    /// Fails if an event with the same name is already registered, unless `allow_existing` is set,
    /// in which case the existing event is returned instead.
    fn register_script_event(
        &self,
        namespace: &str,
        name: &str,
        allow_existing: bool,
    ) -> Result<ScriptEventType, InteropError>;

    /// Registers a system set of the script `owner` in a script namespace (which must start with `script.`), and returns it.
    ///
    /// Fails if a set with the same path is already registered, unless `allow_existing` is set,
    /// in which case the existing set is returned instead. The set is removed from its namespace when its owner unloads,
    /// registering it again gives the same set.
    fn register_script_system_set(
        &self,
        namespace: &str,
        name: &str,
        allow_existing: bool,
        owner: ScriptAttachment,
    ) -> Result<ReflectSystemSet, InteropError>;

    /// Finds a system set by its full path, i.e. `transform.TransformSystems.Propagate` for a Rust set,
    /// or `script.game.ai` for a set registered by a script.
    fn get_system_set_by_name(&self, path: &str) -> Option<ReflectSystemSet>;

    /// Spawns an observer which queues the callback `label` on the script `attachment`, with the payload as argument, whenever the script event is triggered.
    ///
    /// See [`Self::add_script_observer`] for when callbacks run.
    fn add_script_event_observer(
        &self,
        event: ScriptEventType,
        label: String,
        attachment: ScriptAttachment,
    ) -> Result<Entity, InteropError>;

    /// Triggers a script event with the given payload, observers of the event queue their callbacks.
    fn trigger_script_event(
        &self,
        event: ScriptEventType,
        payload: ScriptValue,
    ) -> Result<(), InteropError>;

    /// Spawns an observer which queues the callback `label` on the script `attachment` whenever an event of the given type is triggered.
    ///
    /// The event type must have [`ReflectEvent`] type data. For events which are triggered for components
    /// (i.e. the lifecycle events `AddEvent`, `InsertEvent`, `DiscardEvent`, `RemoveEvent`, `DespawnEvent`), the observer runs for the given components.
    /// If `entities` is non-empty, it only runs for those entities.
    ///
    /// The callback receives a clone of the event as its only argument, and is run by the same machinery as every other script callback
    /// (see [`AppScriptCallbackRunners::run_or_queue`]): right after the operation which triggered the event, unless the script's context
    /// is busy running another callback (e.g. the one that triggered the event), in which case it is queued
    /// and runs as soon as that finishes. The order in which the observers of one event run is unspecified.
    /// The world is already past the change (i.e. removed component data is no longer readable).
    ///
    /// Returns the observer entity, despawn it to remove the observer.
    fn add_script_observer(
        &self,
        event_type: TypeId,
        components: Vec<ComponentType>,
        entities: Vec<Entity>,
        label: String,
        attachment: ScriptAttachment,
    ) -> Result<Entity, InteropError>;

    /// Writes a reflected [`bevy_ecs::message::Message`] (buffered) to the world, using the type's [`ReflectMessage`] type data.
    fn write_message(
        &self,
        message_type: TypeId,
        message: Box<dyn PartialReflect>,
    ) -> Result<(), InteropError>;

    /// Executes a closure with immutable access to the world.
    fn with_world<O, F: FnOnce(&World) -> O>(&self, f: F) -> Result<O, InteropError>;

    /// Executes a closure with mutable access to the world.
    fn with_world_mut<O, F: FnOnce(&mut World) -> O>(&self, f: F) -> Result<O, InteropError>;

    /// Returns the parent of an entity if it has one.
    fn get_parent(&self, entity: Entity) -> Result<Option<Entity>, InteropError>;

    /// Returns all children of an entity.
    fn get_children(&self, entity: Entity) -> Result<Vec<Entity>, InteropError>;

    /// Appends children to the given parent entity.
    fn push_children(&self, parent: Entity, children: &[Entity]) -> Result<(), InteropError>;

    /// Inserts children at a specific index in the parent's child list.
    fn insert_children(
        &self,
        parent: Entity,
        index: usize,
        children: &[Entity],
    ) -> Result<(), InteropError>;

    /// Removes specific children from a parent entity.
    fn remove_children(&self, parent: Entity, children: &[Entity]) -> Result<(), InteropError>;

    /// Sends an AppExit::Success event to the world.
    fn exit(&self) -> Result<(), InteropError>;

    /// Retrieves a schedule by its name.
    fn get_schedule_by_name(&self, schedule_name: String) -> Option<ReflectSchedule>;

    /// Finds a type by its full path, i.e. `bevy_transform::components::transform::Transform` for a Rust type, or
    /// `script.game.Enemy` for a component registered by a script.
    fn get_type_by_name(&self, type_name: &str) -> Result<Option<TypeByName>, InteropError>;

    /// The frozen schema, functions and reprs, see [`ScriptSchema::freeze`]. Fails before the freeze.
    fn script_schema(&'_ self) -> Result<Ref<'_, ScriptSchema>, InteropError>;

    /// Returns the callback runners of all scripting plugins.
    fn script_callback_runners(&'_ self) -> Ref<'_, AppScriptCallbackRunners>;

    /// Returns the component registry.
    fn component_registry(&'_ self) -> Ref<'_, AppScriptComponentRegistry>;

    /// Returns the schedule registry.
    fn schedule_registry(&'_ self) -> Ref<'_, AppScheduleRegistry>;

    /// Returns the current attachment if the guard is being used in the context of one.
    fn current_attachment(&self) -> CurrentScriptAttachment;

    /// Sets the current attachment for the world guard context.
    fn set_current_attachment(&self, attachment: ScriptAttachment);

    /// Registers a dynamic script component in a script namespace (which must start with `script.`), and returns its type.
    ///
    /// Fails if a component with the same namespace and name is already registered, unless `allow_existing` is set,
    /// in which case the existing component is returned instead.
    fn register_script_component(
        &self,
        namespace: &str,
        component_name: &str,
        allow_existing: bool,
    ) -> Result<ComponentType, InteropError>;

    /// Initializes cached registries from the world.
    fn setup_cache(world: &World, attachment: CurrentScriptAttachment) -> RegistryCache;

    /// Initializes cached registries from the world, from raw components. `script_schema` is `None` before the freeze.
    fn setup_cache_raw(
        attachment: CurrentScriptAttachment,
        script_schema: Option<ScriptSchema>,
        schedule_registry: AppScheduleRegistry,
        component_registry: AppScriptComponentRegistry,
        callback_runners: AppScriptCallbackRunners,
    ) -> RegistryCache;
}

impl<'w> WorldExtensions for WorldAccessGuard<'w> {
    fn spawn(&self) -> Result<Entity, InteropError> {
        self.with_world_mut(|world| {
            let mut command_queue = CommandQueue::default();
            let mut commands = Commands::new(&mut command_queue, world);
            let id = commands.spawn_empty().id();
            command_queue.apply(world);
            id
        })
    }

    fn despawn(&self, entity: Entity) -> Result<(), InteropError> {
        if !self.has_entity(entity)? {
            return Err(InteropError::missing_entity(entity));
        }

        self.with_world_mut(|world| {
            let mut queue = CommandQueue::default();
            let mut commands = Commands::new(&mut queue, world);
            commands.entity(entity).remove::<Children>().despawn();
            queue.apply(world);
        })
    }

    fn despawn_recursive(&self, parent: Entity) -> Result<(), InteropError> {
        if !self.has_entity(parent)? {
            return Err(InteropError::missing_entity(parent));
        }
        self.with_world_mut(|world| {
            let mut queue = CommandQueue::default();
            let mut commands = Commands::new(&mut queue, world);
            commands.entity(parent).despawn();
            queue.apply(world);
        })
    }

    fn despawn_descendants(&self, parent: Entity) -> Result<(), InteropError> {
        if !self.has_entity(parent)? {
            return Err(InteropError::missing_entity(parent));
        }

        self.with_world_mut(|world| {
            let mut queue = CommandQueue::default();
            let mut commands = Commands::new(&mut queue, world);
            commands.entity(parent).despawn_related::<Children>();
            queue.apply(world);
        })
    }

    fn has_entity(&self, entity: Entity) -> Result<bool, InteropError> {
        let cell = self.as_unsafe_world_cell()?;
        Ok(cell.get_entity(entity).is_ok() && entity.index().index() != 0)
    }

    fn query(
        &self,
        query: crate::ScriptQueryBuilder,
    ) -> Result<VecDeque<ScriptQueryResult>, InteropError> {
        let script_schema = self.script_schema()?;
        let schema = &script_schema.schema;
        self.with_world_mut(|world| {
            let mut built_query =
                query.as_query_state::<Entity>(world, crate::QueryAccess::MatchOnly);
            // outside of systems, changes are relative to the last update, like `World::query`
            let (last_run, this_run) = (world.last_change_tick(), world.read_change_tick());
            let world = world.as_unsafe_world_cell_readonly();
            // Safety: we have exclusive access to the world, and only read it
            let entities = unsafe { built_query.iter_unchecked(world) };
            Ok(entities
                .filter_map(|entity| {
                    let entity = world.get_entity(entity).ok()?;
                    // Safety: we have exclusive access to the world
                    unsafe { query.result_for(schema, entity, last_run, this_run) }
                })
                .collect())
        })?
    }

    /// insert the component into the entity
    fn insert_component(
        &self,
        entity: Entity,
        registration: ComponentType,
        instance: Box<dyn PartialReflect>,
    ) -> Result<(), InteropError> {
        let type_id = registration.type_id();

        // inserting a value of another type panics inside bevy
        let instance_type_id = instance.get_represented_type_info().map(|i| i.type_id());
        if instance_type_id != Some(type_id) {
            return Err(InteropError::type_mismatch(type_id, instance_type_id));
        }

        let reflect = match instance.try_into_reflect() {
            Ok(reflect) if reflect.as_any().type_id() == type_id => reflect,
            Ok(reflect) => {
                <dyn PartialReflect>::from_reflect(reflect.as_partial_reflect(), self.clone())?
            }
            Err(dynamic) => <dyn PartialReflect>::from_reflect(dynamic.as_ref(), self.clone())?,
        };

        registration.insert_into_entity(self.clone(), entity, reflect)
    }

    /// add a default component to an entity
    fn add_default_component(
        &self,
        entity: Entity,
        registration: ComponentType,
    ) -> Result<(), InteropError> {
        let instance = default_instance(self.clone(), registration.type_id())?;

        registration.insert_into_entity(self.clone(), entity, instance)
    }

    /// remove the component from the entity
    fn remove_component(
        &self,
        entity: Entity,
        registration: ComponentType,
    ) -> Result<(), InteropError> {
        registration.remove_from_entity(self.clone(), entity)
    }

    fn get_component(
        &self,
        entity: Entity,
        component: ComponentType,
    ) -> Result<Option<ReflectReference>, InteropError> {
        if !self.has_component(entity, component.clone())? {
            return Ok(None);
        }
        // SAFETY: the component id and type come from the same `ComponentType`
        Ok(Some(unsafe {
            ReflectReference::component_by_id(
                entity,
                component.component_id(),
                component.type_id(),
                &self.script_schema()?.schema,
            )
        }?))
    }

    fn has_component(
        &self,
        entity: Entity,
        component: ComponentType,
    ) -> Result<bool, InteropError> {
        let cell = self.as_unsafe_world_cell()?;
        let entity = cell
            .get_entity(entity)
            .map_err(|_| InteropError::missing_entity(entity))?;

        Ok(entity.contains_id(component.component_id()))
    }

    fn insert_bundle(
        &self,
        entity: Entity,
        registration: BundleType,
        value: Box<dyn PartialReflect>,
    ) -> Result<(), InteropError> {
        let instance = registration.instance_from_reflect(self.clone(), value)?;
        registration.insert_into_entity(self.clone(), entity, instance)
    }

    fn spawn_bundle(
        &self,
        registration: BundleType,
        value: Box<dyn PartialReflect>,
    ) -> Result<Entity, InteropError> {
        let instance = registration.instance_from_reflect(self.clone(), value)?;
        let entity = self.spawn()?;
        if let Err(e) = registration.insert_into_entity(self.clone(), entity, instance) {
            self.despawn(entity)?;
            return Err(e);
        }
        Ok(entity)
    }

    fn with_component<C: Component, O, F: FnOnce(Option<&C>) -> O>(
        &self,
        entity: Entity,
        f: F,
    ) -> Result<O, InteropError> {
        let type_id = std::any::TypeId::of::<C>();
        let component_id = self.get_component_id(type_id)?.ok_or(
            InteropError::unregistered_component_or_resource_type(type_id),
        )?;
        self.check_archetype_access(entity, component_id, false)?;
        let cell = self.as_unsafe_world_cell()?;
        // Safety: we claimed access to this component and checked the entity is in an allowed archetype
        self.with_read_access(component_id, || {
            f(unsafe { cell.get_entity(entity).ok().and_then(|e| e.get::<C>()) })
        })
        .map_err(Into::into)
    }

    fn with_component_mut<C: Component<Mutability = Mutable>, O, F: FnOnce(Option<Mut<C>>) -> O>(
        &self,
        entity: Entity,
        f: F,
    ) -> Result<O, InteropError> {
        let type_id = std::any::TypeId::of::<C>();
        let component_id = self.get_component_id(type_id)?.ok_or(
            InteropError::unregistered_component_or_resource_type(type_id),
        )?;
        self.check_archetype_access(entity, component_id, true)?;
        let cell = self.as_unsafe_world_cell()?;
        // Safety: we claimed access to this component and checked the entity is in an allowed archetype
        self.with_write_access(component_id, || {
            f(unsafe { cell.get_entity(entity).ok().and_then(|e| e.get_mut::<C>()) })
        })
        .map_err(Into::into)
    }

    fn get_resource(
        &self,
        resource: ResourceType,
    ) -> Result<Option<ReflectReference>, InteropError> {
        if !self.has_resource(resource)? {
            return Ok(None);
        }
        // SAFETY: the resource id and type come from the same `ResourceType`
        Ok(Some(unsafe {
            ReflectReference::resource_by_id(
                resource.resource_id(),
                resource.type_id(),
                &self.script_schema()?.schema,
            )
        }?))
    }

    fn remove_resource(&self, registration: ResourceType) -> Result<(), InteropError> {
        // only types reflected as resources can be removed as one
        ResourceType::of(&self.script_schema()?.schema, registration.type_index())?;
        //  TODO: this shouldn't need entire world access it feels
        self.with_world_mut(|world| {
            let _ = world.remove_resource_by_id(registration.resource_id());
        })
    }

    fn has_resource(&self, resource: ResourceType) -> Result<bool, InteropError> {
        let cell = self.as_unsafe_world_cell()?;
        // Safety: we are not reading the value at all
        let res_ptr = unsafe { cell.get_resource_by_id(resource.resource_id()) };
        Ok(res_ptr.is_some())
    }

    fn with_resource<R: Resource, O, F: FnOnce(&R) -> O>(&self, f: F) -> Result<O, InteropError> {
        let type_id = std::any::TypeId::of::<R>();
        let resource_id = self.get_resource_id(type_id)?.ok_or(
            InteropError::unregistered_component_or_resource_type(type_id),
        )?;
        let cell = self.as_unsafe_world_cell()?;
        // Safety: we claimed access to this resource
        self.with_read_access(resource_id, || {
            Ok(f(unsafe {
                cell.get_resource::<R>()
                    .ok_or_else(|| InteropError::missing_resource(type_id))?
            }))
        })?
    }

    fn with_resource_mut<R: Resource<Mutability = Mutable>, O, F: FnOnce(Mut<R>) -> O>(
        &self,
        f: F,
    ) -> Result<O, InteropError> {
        let type_id = std::any::TypeId::of::<R>();
        let resource_id = self.get_resource_id(type_id)?.ok_or(
            InteropError::unregistered_component_or_resource_type(type_id),
        )?;
        let cell = self.as_unsafe_world_cell()?;
        // Safety: we claimed access to this resource
        self.with_write_access(resource_id, || {
            Ok(f(unsafe {
                cell.get_resource_mut::<R>()
                    .ok_or_else(|| InteropError::missing_resource(type_id))?
            }))
        })?
    }

    fn trigger_event(
        &self,
        event_type: TypeId,
        value: Box<dyn PartialReflect>,
    ) -> Result<(), InteropError> {
        let reflect_event = type_data::<ReflectEvent>(self, event_type, "ReflectEvent")?;
        expect_type(event_type, value.as_ref())?;
        let registry = self.type_registry().clone();
        self.with_world_mut(|world| {
            let registry = registry.read();
            reflect_event.trigger(world, value.as_ref(), &registry);
            // apply the commands of observers, i.e. the callbacks of script observers
            world.flush();
        })
    }

    fn add_script_observer(
        &self,
        event_type: TypeId,
        components: Vec<ComponentType>,
        entities: Vec<Entity>,
        label: String,
        attachment: ScriptAttachment,
    ) -> Result<Entity, InteropError> {
        let reflect_event = type_data::<ReflectEvent>(self, event_type, "ReflectEvent")?;
        let runners = self.script_callback_runners().clone();
        let recipients = Recipients::from(attachment.clone());

        let mut observer = reflect_event.create_observer(Box::new(move |event, mut world| {
            let value = match event.reflect_clone() {
                Ok(value) => value,
                Err(e) => {
                    bevy_log::error!("script observer could not clone its event: {e}");
                    return;
                }
            };
            let reference = match world
                .get_resource::<ScriptSchema>()
                .ok_or(ReferenceError::NoTypeTable("no script schema"))
                .and_then(|schema| {
                    ReflectReference::allocated_boxed(value.into_partial_reflect(), &schema.schema)
                }) {
                Ok(reference) => reference,
                Err(e) => {
                    bevy_log::error!("script observer could not pass its event: {e}");
                    return;
                }
            };
            run_observer_callback(
                &mut world,
                &runners,
                &recipients,
                &label,
                ScriptValue::Reference(reference),
            );
        }));
        for component in components {
            observer = observer.with_component(component.component_id());
        }
        if !entities.is_empty() {
            observer = observer.with_entities(entities);
        }
        // removed again when the script is unloaded
        self.with_world_mut(|world| {
            world
                .spawn((observer, crate::ScriptObserverOwner(attachment)))
                .id()
        })
    }

    fn register_script_export(
        &self,
        namespace: &str,
        name: &str,
        label: String,
        owner: ScriptAttachment,
    ) -> Result<(), InteropError> {
        validate_script_namespace_and_name(namespace, name)?;
        self.component_registry()
            .write()
            .register_export(crate::ScriptExport {
                name: name.to_owned(),
                namespace: namespace.to_owned(),
                owner,
                label,
            })
    }

    fn call_script_export(
        &self,
        path: &str,
        args: Vec<ScriptValue>,
    ) -> Result<ScriptValue, InteropError> {
        // looked up on every call, so replaced exports are picked up and removed ones fail
        let export = self
            .component_registry()
            .read()
            .get_export(path)
            .cloned()
            .ok_or_else(|| {
                InteropError::string(format!(
                    "the exported function `{path}` does not exist (anymore): the script that exported it may have been unloaded"
                ))
            })?;
        let runners = self.script_callback_runners().clone();
        let recipients = Recipients::from(export.owner.clone());
        let results = runners.run(self.clone(), &recipients, &export.label, args)?;
        match results.into_iter().next() {
            Some((_, Ok(value))) => Ok(value),
            Some((_, Err(e))) if e.is_context_busy() => Err(InteropError::string(format!(
                "cannot call the exported function `{path}` right now: the script {} that exports it is currently running. \
                Exported functions cannot be called by a script from inside a callback of the same script context (including scripts sharing it), \
                call the function directly instead, or use `queue_script_callback`.",
                export.owner
            ))),
            Some((_, Err(e))) => Err(e),
            None => Err(InteropError::string(format!(
                "cannot call the exported function `{path}`: the script {} that exports it is not loaded",
                export.owner
            ))),
        }
    }

    fn register_script_event(
        &self,
        namespace: &str,
        name: &str,
        allow_existing: bool,
    ) -> Result<ScriptEventType, InteropError> {
        validate_script_namespace_and_name(namespace, name)?;
        let path = script_path(namespace, name);
        let component_registry = self.component_registry();
        let mut registry = component_registry.write();
        if let Some(existing) = registry.get_event(&path) {
            if allow_existing {
                return Ok(existing.clone());
            }
            return Err(InteropError::unsupported_operation(
                None,
                None,
                format!(
                    "script registered event '{path}' already exists, pass `allow_existing = true` to get the existing registration instead"
                ),
            ));
        }
        if registry.get(&path).is_some() {
            return Err(InteropError::unsupported_operation(
                None,
                None,
                format!("a script registered component named '{path}' already exists"),
            ));
        }
        if registry.get_export(&path).is_some() {
            return Err(InteropError::unsupported_operation(
                None,
                None,
                format!("a function named '{path}' is already exported"),
            ));
        }
        if registry.get_system_set_owner(&path).is_some() {
            return Err(InteropError::unsupported_operation(
                None,
                None,
                format!("a script registered system set named '{path}' already exists"),
            ));
        }
        let registration = ScriptEventType { name: path.into() };
        registry.register_event(registration.clone());
        Ok(registration)
    }

    fn register_script_system_set(
        &self,
        namespace: &str,
        name: &str,
        allow_existing: bool,
        owner: ScriptAttachment,
    ) -> Result<ReflectSystemSet, InteropError> {
        validate_script_namespace_and_name(namespace, name)?;
        let path = script_path(namespace, name);
        let component_registry = self.component_registry();
        let mut registry = component_registry.write();
        if registry.get_system_set_owner(&path).is_some() && !allow_existing {
            return Err(InteropError::unsupported_operation(
                None,
                None,
                format!(
                    "script registered system set '{path}' already exists, pass `allow_existing = true` to get the existing set instead"
                ),
            ));
        }
        if registry.get(&path).is_some()
            || registry.get_event(&path).is_some()
            || registry.get_export(&path).is_some()
        {
            return Err(InteropError::unsupported_operation(
                None,
                None,
                format!(
                    "a script registered component, event or exported function named '{path}' already exists"
                ),
            ));
        }
        if registry.get_system_set_owner(&path).is_none() {
            registry.register_system_set(path.clone(), owner);
        }
        Ok(ReflectSystemSet::from_interned(
            ScriptNamedSet(path).intern(),
        ))
    }

    fn get_system_set_by_name(&self, path: &str) -> Option<ReflectSystemSet> {
        let set = if path.starts_with(SCRIPT_NAMESPACE_PREFIX) {
            self.component_registry()
                .read()
                .get_system_set_owner(path)
                .map(|_| ScriptNamedSet(path.to_owned()).intern())
        } else {
            self.with_resource(|registry: &ScriptSystemSetRegistry| registry.get(path))
                .ok()
                .flatten()
        };
        set.map(ReflectSystemSet::from_interned)
    }

    fn add_script_event_observer(
        &self,
        event: ScriptEventType,
        label: String,
        attachment: ScriptAttachment,
    ) -> Result<Entity, InteropError> {
        let name = event.name;
        let runners = self.script_callback_runners().clone();
        let recipients = Recipients::from(attachment.clone());
        let observer = Observer::new(move |event: On<ScriptEvent>, mut world: DeferredWorld| {
            if event.name != name {
                return;
            }
            run_observer_callback(
                &mut world,
                &runners,
                &recipients,
                &label,
                event.payload.clone(),
            );
        });
        // removed again when the script is unloaded
        self.with_world_mut(|world| {
            world
                .spawn((observer, crate::ScriptObserverOwner(attachment)))
                .id()
        })
    }

    fn trigger_script_event(
        &self,
        event: ScriptEventType,
        payload: ScriptValue,
    ) -> Result<(), InteropError> {
        self.with_world_mut(|world| {
            world.trigger(ScriptEvent {
                name: event.name,
                payload,
            });
            // apply the commands of observers, i.e. the callbacks of script observers
            world.flush();
        })
    }

    fn write_message(
        &self,
        message_type: TypeId,
        value: Box<dyn PartialReflect>,
    ) -> Result<(), InteropError> {
        let reflect_message = type_data::<ReflectMessage>(self, message_type, "ReflectMessage")?;
        expect_type(message_type, value.as_ref())?;
        let registry = self.type_registry().clone();
        self.with_world_mut(|world| {
            let registry = registry.read();
            reflect_message.write_message(world, value.as_ref(), &registry);
        })
    }

    fn with_world<O, F: FnOnce(&World) -> O>(&self, f: F) -> Result<O, InteropError> {
        self.with_world_access(f).map_err(Into::into)
    }

    fn with_world_mut<O, F: FnOnce(&mut World) -> O>(&self, f: F) -> Result<O, InteropError> {
        self.with_world_mut_access(f).map_err(Into::into)
    }

    fn get_parent(&self, entity: Entity) -> Result<Option<Entity>, InteropError> {
        if !self.has_entity(entity)? {
            return Err(InteropError::missing_entity(entity));
        }

        self.with_component(entity, |c: Option<&ChildOf>| c.map(|c| c.parent()))
    }

    fn get_children(&self, entity: Entity) -> Result<Vec<Entity>, InteropError> {
        if !self.has_entity(entity)? {
            return Err(InteropError::missing_entity(entity));
        }

        self.with_component(entity, |c: Option<&Children>| {
            c.map(|c| c.to_vec()).unwrap_or_default()
        })
    }

    fn push_children(&self, parent: Entity, children: &[Entity]) -> Result<(), InteropError> {
        // verify entities exist
        if !self.has_entity(parent)? {
            return Err(InteropError::missing_entity(parent));
        }
        for c in children {
            if !self.has_entity(*c)? {
                return Err(InteropError::missing_entity(*c));
            }
        }
        self.with_world_mut(|world| {
            let mut queue = CommandQueue::default();
            let mut commands = Commands::new(&mut queue, world);
            commands.entity(parent).add_children(children);
            queue.apply(world);
        })
    }

    fn insert_children(
        &self,
        parent: Entity,
        index: usize,
        children: &[Entity],
    ) -> Result<(), InteropError> {
        if !self.has_entity(parent)? {
            return Err(InteropError::missing_entity(parent));
        }

        for c in children {
            if !self.has_entity(*c)? {
                return Err(InteropError::missing_entity(*c));
            }
        }

        self.with_world_mut(|world| {
            let mut queue = CommandQueue::default();
            let mut commands = Commands::new(&mut queue, world);
            commands.entity(parent).insert_children(index, children);
            queue.apply(world);
        })
    }

    fn remove_children(&self, parent: Entity, children: &[Entity]) -> Result<(), InteropError> {
        if !self.has_entity(parent)? {
            return Err(InteropError::missing_entity(parent));
        }

        for c in children {
            if !self.has_entity(*c)? {
                return Err(InteropError::missing_entity(*c));
            }
        }
        self.with_world_mut(|world| {
            let mut queue = CommandQueue::default();
            let mut commands = Commands::new(&mut queue, world);
            commands.entity(parent).detach_children(children);
            queue.apply(world);
        })
    }

    fn exit(&self) -> Result<(), InteropError> {
        self.with_world_mut(|world| {
            world.write_message(AppExit::Success);
        })
    }

    fn get_schedule_by_name(&self, schedule_name: String) -> Option<ReflectSchedule> {
        let schedule_registry = self.schedule_registry();
        let schedule_registry = schedule_registry.read();

        schedule_registry
            .get_schedule_by_name(&schedule_name)
            .cloned()
    }

    fn get_type_by_name(&self, type_name: &str) -> Result<Option<TypeByName>, InteropError> {
        let type_id = self
            .type_registry()
            .read()
            .get_with_type_path(type_name)
            .map(|registration| registration.type_id());
        if let Some(type_id) = type_id {
            return Ok(self
                .script_schema()?
                .schema
                .type_index_of(type_id)
                .map(UnionV::new_left));
        }
        // the components registered by scripts, by full path (i.e. `script.game.Enemy`)
        let components = self.component_registry();
        let components = components.read();
        Ok(components
            .get(type_name)
            .map(|component| UnionV::new_right(component.component.clone())))
    }

    fn script_schema(&'_ self) -> Result<Ref<'_, ScriptSchema>, InteropError> {
        self.get_cached_registry()
            .ok_or_else(|| InteropError::message("the script functions aren't frozen yet"))
    }

    fn script_callback_runners(&'_ self) -> Ref<'_, AppScriptCallbackRunners> {
        #[allow(
            clippy::unwrap_used,
            reason = "internal domain boundary, enforced at creation of the guard"
        )]
        self.get_cached_registry().unwrap()
    }

    fn component_registry(&'_ self) -> Ref<'_, AppScriptComponentRegistry> {
        #[allow(
            clippy::unwrap_used,
            reason = "internal domain boundary, enforced at creation of the guard"
        )]
        self.get_cached_registry().unwrap()
    }

    fn schedule_registry(&'_ self) -> Ref<'_, AppScheduleRegistry> {
        #[allow(
            clippy::unwrap_used,
            reason = "internal domain boundary, enforced at creation of the guard"
        )]
        self.get_cached_registry().unwrap()
    }

    fn current_attachment(&self) -> CurrentScriptAttachment {
        self.get_cached_registry::<CurrentScriptAttachment>()
            .map(|r| r.clone())
            .unwrap_or_else(CurrentScriptAttachment::empty)
    }

    fn set_current_attachment(&self, attachment: ScriptAttachment) {
        self.replace_cached_registry::<CurrentScriptAttachment>(CurrentScriptAttachment(Some(
            attachment,
        )));
    }

    fn register_script_component(
        &self,
        namespace: &str,
        component_name: &str,
        allow_existing: bool,
    ) -> Result<ComponentType, InteropError> {
        validate_script_namespace_and_name(namespace, component_name)?;
        let path = script_path(namespace, component_name);
        let component_registry = self.component_registry();
        let component_registry_read = component_registry.read();
        if let Some(existing) = component_registry_read.get(&path) {
            if allow_existing {
                return Ok(existing.component.clone());
            }
            return Err(InteropError::unsupported_operation(
                None,
                None,
                format!(
                    "script registered component '{path}' already exists, pass `allow_existing = true` to get the existing registration instead"
                ),
            ));
        }
        if component_registry_read.get_export(&path).is_some() {
            return Err(InteropError::unsupported_operation(
                None,
                None,
                format!("a function named '{path}' is already exported"),
            ));
        }
        if component_registry_read.get_event(&path).is_some() {
            return Err(InteropError::unsupported_operation(
                None,
                None,
                format!("a script registered event named '{path}' already exists"),
            ));
        }
        if component_registry_read
            .get_system_set_owner(&path)
            .is_some()
        {
            return Err(InteropError::unsupported_operation(
                None,
                None,
                format!("a script registered system set named '{path}' already exists"),
            ));
        }

        let component_id = self.with_world_mut_access(|w| {
            let descriptor = unsafe {
                // Safety: same safety guarantees as ComponentDescriptor::new
                // we know the type in advance
                // we only use this method to name the component
                ComponentDescriptor::new_with_layout(
                    path.clone(),
                    DynamicComponent::STORAGE_TYPE,
                    Layout::new::<DynamicComponent>(),
                    needs_drop::<DynamicComponent>().then_some(|x| x.drop_as::<DynamicComponent>()),
                    true,
                    false,
                    ComponentCloneBehavior::Default,
                    None,
                )
            };
            w.register_component_with_descriptor(descriptor)
        })?;
        drop(component_registry_read);
        // Safety: the component was just registered with a `DynamicComponent` layout
        let component = unsafe {
            ComponentType::script_component(&self.script_schema()?.schema, component_id, &path)
        }?;
        component_registry.write().register(DynamicComponentInfo {
            name: component_name.to_owned(),
            namespace: namespace.to_owned(),
            component: component.clone(),
        });
        Ok(component)
    }

    fn setup_cache_raw(
        attachment: CurrentScriptAttachment,
        script_schema: Option<ScriptSchema>,
        schedule_registry: AppScheduleRegistry,
        component_registry: AppScriptComponentRegistry,
        callback_runners: AppScriptCallbackRunners,
    ) -> RegistryCache {
        debug_assert_eq!(ScriptSchema::SLOT, 0);
        debug_assert_eq!(AppScheduleRegistry::SLOT, 1);
        debug_assert_eq!(AppScriptComponentRegistry::SLOT, 2);
        debug_assert_eq!(CurrentScriptAttachment::SLOT, 3);
        debug_assert_eq!(AppScriptCallbackRunners::SLOT, 4);

        [
            schema_slot(script_schema),
            Rc::new(RefCell::new(schedule_registry)),
            Rc::new(RefCell::new(component_registry)),
            Rc::new(RefCell::new(attachment)),
            Rc::new(RefCell::new(callback_runners)),
        ]
    }

    fn setup_cache(world: &World, attachment: CurrentScriptAttachment) -> RegistryCache {
        Self::setup_cache_raw(
            attachment,
            world.get_resource::<ScriptSchema>().cloned(),
            world
                .get_resource::<AppScheduleRegistry>()
                .cloned()
                .unwrap_or_default(),
            world
                .get_resource::<AppScriptComponentRegistry>()
                .cloned()
                .unwrap_or_default(),
            world
                .get_resource::<AppScriptCallbackRunners>()
                .cloned()
                .unwrap_or_default(),
        )
    }
}

/// Fails unless `value` represents the type `expected`.
fn expect_type(expected: TypeId, value: &dyn PartialReflect) -> Result<(), InteropError> {
    let received = value.get_represented_type_info().map(|info| info.type_id());
    if received == Some(expected) {
        Ok(())
    } else {
        Err(InteropError::type_mismatch(expected, received))
    }
}

/// The type data `D` of the type `type_id`, or an error naming it.
fn type_data<D: TypeData + Clone>(
    world: &WorldAccessGuard<'_>,
    type_id: TypeId,
    name: &str,
) -> Result<D, InteropError> {
    let registry = world.type_registry();
    let registry = registry.read();
    registry
        .get_type_data::<D>(type_id)
        .cloned()
        .ok_or_else(|| crate::query::missing_type_data_in(&registry, type_id, name))
}

/// Delivers an event to the callback of a script observer through the callback runners.
///
/// Runs once the commands of the triggering operation are applied, see [`AppScriptCallbackRunners::run_or_queue`].
/// Errors are reported through [`AppScriptCallbackRunners::report_error`].
fn run_observer_callback(
    world: &mut DeferredWorld,
    runners: &AppScriptCallbackRunners,
    recipients: &Recipients,
    label: &str,
    arg: ScriptValue,
) {
    let runners = runners.clone();
    let recipients = recipients.clone();
    let label = label.to_owned();
    world.commands().queue(move |world: &mut World| {
        let cache = WorldAccessGuard::setup_cache(world, CurrentScriptAttachment::empty());
        WorldGuard::with_static_guard(world, cache, |guard| {
            let context = || format!("in observer callback: {label}");
            match runners.run_or_queue(guard.clone(), &recipients, &label, vec![arg]) {
                Ok(results) => {
                    for (attachment, result) in results {
                        if let Err(e) = result {
                            runners.report_error(guard.clone(), Some(&attachment), context(), e);
                        }
                    }
                }
                Err(e) => runners.report_error(guard, None, context(), e),
            }
        })
    });
}

/// The schema's cache slot: a placeholder before the freeze, so [`WorldExtensions::script_schema`] finds nothing.
fn schema_slot(script_schema: Option<ScriptSchema>) -> Rc<RefCell<dyn std::any::Any>> {
    match script_schema {
        Some(script_schema) => Rc::new(RefCell::new(script_schema)),
        None => Rc::new(RefCell::new(())),
    }
}

impl CachedRegistry for AppScheduleRegistry {
    const SLOT: usize = 1;
}
impl CachedRegistry for AppScriptComponentRegistry {
    const SLOT: usize = 2;
}

/// The script whose callback is currently running, cached in each world guard.
///
/// [`None`] when no script is running, see [`Self::empty`].
#[derive(Clone, Default)]
pub struct CurrentScriptAttachment(pub Option<ScriptAttachment>);

impl CurrentScriptAttachment {
    /// No script is running.
    ///
    /// Use this when creating a guard which is not tied to one script, e.g. in a system running callbacks on many scripts.
    /// Each callback marks its own script as current for the duration of the call (see `ScriptingHandler::handle` in core).
    pub fn empty() -> Self {
        Self(None)
    }
}
impl CachedRegistry for CurrentScriptAttachment {
    const SLOT: usize = 3;
}
impl CachedRegistry for AppScriptCallbackRunners {
    const SLOT: usize = 4;
}

/// Default constructs an instance of the given type, using its `ReflectDefault` or `ReflectFromWorld` type data.
pub(crate) fn default_instance(
    world: WorldGuard,
    type_id: TypeId,
) -> Result<Box<dyn Reflect>, InteropError> {
    let (default_td, from_world_td) = {
        let registry = world.type_registry();
        let registry = registry.read();
        (
            registry.get_type_data::<ReflectDefault>(type_id).cloned(),
            registry.get_type_data::<ReflectFromWorld>(type_id).cloned(),
        )
    };
    if let Some(default_td) = default_td {
        Ok(default_td.default())
    } else if let Some(from_world_td) = from_world_td {
        world.with_world_mut(|world| from_world_td.from_world(world))
    } else {
        Err(crate::query::missing_type_data_in(
            &world.type_registry().read(),
            type_id,
            "ReflectDefault or ReflectFromWorld",
        ))
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::{Bound, FunctionScope};
    use bevy_asset::Handle;
    use bevy_reflect::Reflect;
    use std::sync::Arc;
    use test_utils::test_data::{
        CompWithDefaultAndComponentData, GetTestEntityId, SimpleStruct, TestBundle,
        TestNestedBundle, TestResource, setup_world,
    };

    #[test]
    fn lookup_prefers_own_functions_then_variants_then_groups() {
        use crate::{
            EnumVariantRef, FunctionGroup, LookupOn, Receiver, ScriptMember,
            function::namespace::NamespaceBuilder, lookup, members_on,
        };
        use test_utils::test_data::{SimpleEnum, SimpleTupleStruct};

        enum TypeGroup {}
        enum VariantGroup {}
        enum ValueGroup {}
        let group = |receiver| FunctionGroup {
            name: "test".into(),
            receiver,
            applies_to: None,
            docs: None,
        };
        let mut world = setup_world(|_, _| {});
        NamespaceBuilder::<TypeGroup>::group(&mut world, group(Receiver::Type))
            .register("describe", |_: TypeIndex| 1usize)
            .register("Unit", |_: TypeIndex| 1usize);
        NamespaceBuilder::<VariantGroup>::group(&mut world, group(Receiver::Variant))
            .register("describe", |_: EnumVariantRef| 1usize);
        NamespaceBuilder::<ValueGroup>::group(&mut world, group(Receiver::Value))
            .register("value_only", |_: ReflectReference| 1usize);
        NamespaceBuilder::<SimpleStruct>::new_unregistered(&mut world)
            .register("describe", || 2usize);
        NamespaceBuilder::<SimpleEnum>::new_unregistered(&mut world).register("Struct", || 1usize);
        let script_schema = frozen(&mut world);
        let index_of = |type_id| script_schema.schema.type_index_of(type_id).unwrap();
        let symbol = |name| script_schema.symbol(name).unwrap();
        // names no member has aren't symbols
        let on_type = |type_id, name| {
            let name = script_schema.symbol(name)?;
            lookup(&script_schema, LookupOn::Type(index_of(type_id)), name)
        };
        let scope_of = |member| match member {
            Some(ScriptMember::Function(function) | ScriptMember::Shared { function, .. }) => {
                script_schema.functions.get(function).unwrap().scope.clone()
            }
            member => panic!("not a function: {member:?}"),
        };

        // functions of groups on types are bound to the type
        let tuple_struct = index_of(TypeId::of::<SimpleTupleStruct>());
        let shared = on_type(TypeId::of::<SimpleTupleStruct>(), "describe");
        assert!(
            matches!(shared, Some(ScriptMember::Shared { bound: Bound::Type(type_index), .. }) if type_index == tuple_struct)
        );
        assert_eq!(
            scope_of(shared),
            FunctionScope::Group(TypeId::of::<TypeGroup>())
        );
        // functions on the type itself take priority
        assert_eq!(
            scope_of(on_type(TypeId::of::<SimpleStruct>(), "describe")),
            FunctionScope::OnType(TypeId::of::<SimpleStruct>())
        );
        assert_eq!(on_type(TypeId::of::<SimpleStruct>(), "missing"), None);

        // variants come after the type's own functions, before groups
        let enum_id = TypeId::of::<SimpleEnum>();
        let Some(ScriptMember::Variant(unit)) = on_type(enum_id, "Unit") else {
            panic!("expected the variant")
        };
        assert!(matches!(
            on_type(enum_id, "Struct"),
            Some(ScriptMember::Function(_))
        ));
        // not an enum, so the group's
        assert!(matches!(
            on_type(TypeId::of::<SimpleStruct>(), "Unit"),
            Some(ScriptMember::Shared { .. })
        ));

        // functions of groups on variants are bound to the variant
        let on_variant = lookup(&script_schema, LookupOn::Variant(unit), symbol("describe"));
        assert!(
            matches!(on_variant, Some(ScriptMember::Shared { bound: Bound::Variant(variant), .. }) if variant == unit)
        );
        assert_eq!(
            scope_of(on_variant),
            FunctionScope::Group(TypeId::of::<VariantGroup>())
        );

        // functions of groups on values are methods of values, not of types
        let simple_struct = index_of(TypeId::of::<SimpleStruct>());
        assert_eq!(
            scope_of(lookup(
                &script_schema,
                LookupOn::Value(simple_struct),
                symbol("value_only")
            )),
            FunctionScope::Group(TypeId::of::<ValueGroup>())
        );
        assert_eq!(on_type(TypeId::of::<SimpleStruct>(), "value_only"), None);

        // listing gives what looking up each name gives
        for on in [
            LookupOn::Type(index_of(enum_id)),
            LookupOn::Value(simple_struct),
            LookupOn::Variant(unit),
        ] {
            let members: Vec<_> = members_on(&script_schema, on).collect();
            assert!(!members.is_empty());
            for (name, member) in members {
                assert_eq!(lookup(&script_schema, on, name), Some(member));
            }
        }
    }

    /// Freezes the world's functions and types, see [`ScriptSchema::freeze`].
    fn frozen(world: &mut World) -> ScriptSchema {
        ScriptSchema::freeze(world);
        world.resource::<ScriptSchema>().clone()
    }

    /// A guard of the world, frozen first unless it already is: the param types are built from the schema.
    fn make_guard(world: &mut World) -> WorldAccessGuard<'_> {
        if !world.contains_resource::<ScriptSchema>() {
            // backs script components, as registered by `DynamicScriptComponentPlugin`
            world
                .resource::<bevy_ecs::reflect::AppTypeRegistry>()
                .write()
                .register::<DynamicComponent>();
            ScriptSchema::freeze(world);
        }
        let cache = WorldAccessGuard::setup_cache(world, CurrentScriptAttachment::empty());
        WorldAccessGuard::new_exclusive(world, cache)
    }

    fn comp_reg<C: Component + Reflect>(guard: &WorldAccessGuard<'_>) -> ComponentType {
        ComponentType::of_type::<C>(&guard.script_schema().unwrap().schema).unwrap()
    }

    fn res_reg<R: Resource + Reflect>(guard: &WorldAccessGuard<'_>) -> ResourceType {
        ResourceType::of(
            &guard.script_schema().unwrap().schema,
            type_index::<R>(guard),
        )
        .unwrap()
    }

    /// The type index of `T` in the frozen schema
    fn type_index<T: 'static>(guard: &WorldAccessGuard<'_>) -> TypeIndex {
        guard
            .script_schema()
            .unwrap()
            .schema
            .type_index_of(TypeId::of::<T>())
            .unwrap()
    }

    // ── spawn / has_entity ──────────────────────────────────

    #[test]
    fn spawn_produces_valid_entity() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);
        let e = guard.spawn().unwrap();
        assert!(guard.has_entity(e).unwrap());
        assert_eq!(guard.has_entity(e).unwrap(), guard.has_entity(e).unwrap());
    }

    // ── despawn ───────────────────────────────────────────────────────────────

    #[test]
    fn despawn_invalidates_entity() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);
        let e = guard.spawn().unwrap();
        guard.despawn(e).unwrap();
        assert!(!guard.has_entity(e).unwrap());
    }

    #[test]
    fn despawn_missing_entity_errors() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);
        let e = guard.spawn().unwrap();
        guard.despawn(e).unwrap();
        assert!(guard.despawn(e).is_err());
    }

    // ── despawn_recursive / despawn_descendants ───────────────────────────────

    #[test]
    fn despawn_recursive_removes_parent_and_child() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);
        let parent = guard.spawn().unwrap();
        let child = guard.spawn().unwrap();
        guard.push_children(parent, &[child]).unwrap();
        guard.despawn_recursive(parent).unwrap();
        assert!(!guard.has_entity(parent).unwrap());
        assert!(!guard.has_entity(child).unwrap());
    }

    #[test]
    fn despawn_descendants_keeps_parent_removes_child() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);
        let parent = guard.spawn().unwrap();
        let child = guard.spawn().unwrap();
        guard.push_children(parent, &[child]).unwrap();
        guard.despawn_descendants(parent).unwrap();
        assert!(guard.has_entity(parent).unwrap());
        assert!(!guard.has_entity(child).unwrap());
    }

    // ── component CRUD ────────────────────────────────────────────────────────

    #[test]
    fn add_default_has_get_remove_component_roundtrip() {
        let mut world = setup_world(|_, _| {});
        ScriptSchema::freeze(&mut world);
        let guard = make_guard(&mut world);
        let e = guard.spawn().unwrap();
        let reg = comp_reg::<CompWithDefaultAndComponentData>(&guard);

        assert!(!guard.has_component(e, reg.clone()).unwrap());
        assert!(guard.get_component(e, reg.clone()).unwrap().is_none());

        guard.add_default_component(e, reg.clone()).unwrap();

        assert!(guard.has_component(e, reg.clone()).unwrap());
        assert!(guard.get_component(e, reg.clone()).unwrap().is_some());

        guard.remove_component(e, reg.clone()).unwrap();

        assert!(!guard.has_component(e, reg).unwrap());
    }

    // ── with_component access-map: all four conflict cases ────────────────────

    #[test]
    fn with_component_reads_share_and_writes_conflict() {
        type C = CompWithDefaultAndComponentData;
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);
        let e = guard.spawn().unwrap();
        guard
            .add_default_component(e, comp_reg::<C>(&guard))
            .unwrap();

        // two shared borrows of the same component must not conflict
        let result = guard.with_component(e, |_: Option<&C>| {
            guard.with_component(e, |_: Option<&C>| ())
        });
        assert!(result.unwrap().is_ok());

        // a write excludes reads, and changes the component
        let result = guard.with_component_mut(e, |c: Option<Mut<C>>| {
            c.unwrap().0 = "written".to_owned();
            guard.with_component(e, |_: Option<&C>| ())
        });
        assert!(result.unwrap().is_err());
        let value = guard.with_component(e, |c: Option<&C>| c.unwrap().0.clone());
        assert_eq!(value.unwrap(), "written");
    }

    // ── resource operations ───────────────────────────────────────────────────

    #[test]
    fn has_resource_and_get_resource_and_remove_resource() {
        let mut world = setup_world(|_, _| {});
        let script_schema = frozen(&mut world);
        let guard = make_guard(&mut world);
        let reg = res_reg::<TestResource>(&guard);

        assert!(guard.has_resource(reg).unwrap());
        let ref_ = guard.get_resource(reg).unwrap().unwrap();

        guard.remove_resource(reg).unwrap();

        assert!(!guard.has_resource(reg).unwrap());
        assert!(guard.get_resource(reg).unwrap().is_none());
        // references made before the removal fail
        let frame = script_schema
            .frame(guard, bevy_mod_scripting_asset::Language::Unknown)
            .unwrap();
        assert!(crate::with_reflect(&frame, &ref_, |_| Ok(())).is_err());
    }

    // ── with_resource access-map: all four conflict cases ────────────────────

    #[test]
    fn with_resource_read_read_succeeds() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);

        let result =
            guard.with_resource(|_: &TestResource| guard.with_resource(|_: &TestResource| ()));
        assert!(result.unwrap().is_ok());
    }

    #[test]
    fn with_resource_write_read_conflicts() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);

        let result = guard
            .with_resource_mut(|_: Mut<TestResource>| guard.with_resource(|_: &TestResource| ()));
        assert!(result.unwrap().is_err());
    }

    #[test]
    fn with_resource_read_write_conflicts() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);

        let result = guard
            .with_resource(|_: &TestResource| guard.with_resource_mut(|_: Mut<TestResource>| ()));
        assert!(result.unwrap().is_err());
    }

    #[test]
    fn with_resource_write_write_conflicts() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);

        let result = guard.with_resource_mut(|_: Mut<TestResource>| {
            guard.with_resource_mut(|_: Mut<TestResource>| ())
        });
        assert!(result.unwrap().is_err());
    }

    // ── hierarchy ─────────────────────────────────────────────────────────────

    #[test]
    fn push_get_remove_children_and_get_parent() {
        let mut world = setup_world(|_, _| {});
        world.register_component::<ChildOf>();
        world.register_component::<Children>();
        let guard = make_guard(&mut world);
        let parent = guard.spawn().unwrap();
        let c1 = guard.spawn().unwrap();
        let c2 = guard.spawn().unwrap();

        assert_eq!(guard.get_parent(c1).unwrap(), None);

        guard.push_children(parent, &[c1, c2]).unwrap();

        assert_eq!(guard.get_children(parent).unwrap().len(), 2);
        assert_eq!(guard.get_parent(c1).unwrap(), Some(parent));

        guard.remove_children(parent, &[c1]).unwrap();
        assert_eq!(guard.get_children(parent).unwrap(), vec![c2]);
    }

    #[test]
    fn insert_children_at_index() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);
        let parent = guard.spawn().unwrap();
        let c1 = guard.spawn().unwrap();
        let c2 = guard.spawn().unwrap();
        let c3 = guard.spawn().unwrap();
        guard.push_children(parent, &[c1, c3]).unwrap();
        guard.insert_children(parent, 1, &[c2]).unwrap();
        assert_eq!(guard.get_children(parent).unwrap()[1], c2);
    }

    #[test]
    fn hierarchy_ops_error_on_missing_entity() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);
        let ghost = guard.spawn().unwrap();
        guard.despawn(ghost).unwrap();

        assert!(guard.get_parent(ghost).is_err());
        assert!(guard.get_children(ghost).is_err());
        assert!(guard.push_children(ghost, &[]).is_err());
        assert!(guard.insert_children(ghost, 0, &[]).is_err());
        assert!(guard.remove_children(ghost, &[]).is_err());
        assert!(guard.despawn_recursive(ghost).is_err());
        assert!(guard.despawn_descendants(ghost).is_err());
    }

    // ── type registry helpers ─────────────────────────────────────────────────

    #[test]
    fn get_type_by_name_and_param_types_classify_correctly() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);
        let simple = guard
            .get_type_by_name("test_utils::test_data::SimpleStruct")
            .unwrap()
            .unwrap();
        assert_eq!(
            simple.into_left().ok(),
            Some(type_index::<SimpleStruct>(&guard))
        );
        assert!(guard.get_type_by_name("NoSuchType_XYZ").unwrap().is_none());

        let script_schema = guard.script_schema().unwrap();
        let schema = &script_schema.schema;
        let component = type_index::<CompWithDefaultAndComponentData>(&guard);
        let resource = type_index::<TestResource>(&guard);
        assert!(ComponentType::of(schema, component).is_ok());
        assert!(ComponentType::of(schema, type_index::<usize>(&guard)).is_err());
        assert!(ComponentType::of(schema, resource).is_err());
        assert!(ResourceType::of(schema, resource).is_ok());
        assert!(ResourceType::of(schema, component).is_err());
        assert!(BundleType::of(schema, type_index::<TestBundle>(&guard)).is_ok());
        assert!(BundleType::of(schema, resource).is_err());
    }

    // ── dynamic component registration ────────────────────────────────────────

    #[test]
    fn register_script_component_and_duplicate_errors() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);
        guard
            .register_script_component("script.test", "MyDynComp", false)
            .unwrap();
        assert!(
            guard
                .register_script_component("script.test", "MyDynComp", false)
                .is_err()
        );
        assert!(
            guard
                .component_registry()
                .read()
                .get("script.test.MyDynComp")
                .is_some()
        );
    }

    #[test]
    fn type_catalogue_indexes_namespaces_and_suggests_similar_ones() {
        use crate::{ScriptNamespace, similar_namespaces};

        #[derive(Reflect)]
        struct DefaultNs;
        #[derive(Reflect)]
        struct InTransform;

        let mut world = setup_world(|_, registry| {
            registry.register::<DefaultNs>();
            registry.register::<InTransform>();
            registry.register_type_data_with::<InTransform, ScriptNamespace, _>("bevy_transform");
        });
        let script_schema = frozen(&mut world);
        let catalogue = &script_schema.types;

        // defined in this crate's test module
        let default_ns = catalogue
            .types_in("bevy_mod_scripting_bindings")
            .find(|(name, _)| *name == "DefaultNs")
            .map(|(_, type_index)| type_index);
        assert_eq!(
            default_ns,
            script_schema
                .schema
                .type_index_of(TypeId::of::<DefaultNs>())
        );
        let in_transform: Vec<_> = catalogue
            .types_in("bevy_transform")
            .map(|(name, _)| name)
            .collect();
        assert_eq!(in_transform, ["InTransform"]);
        assert_eq!(catalogue.types_in("does_not_exist").count(), 0);

        let similar = |requested| similar_namespaces(requested, catalogue.namespaces());
        assert_eq!(similar("bevy_transfrom"), ["bevy_transform"]);
        // substrings count as similar
        assert_eq!(similar("transform"), ["bevy_transform"]);
        assert!(similar("zzzzzzzzzzzz").is_empty());
    }

    #[test]
    fn first_script_namespace_wins() {
        use crate::{ScriptNamespace, set_script_namespace_if_unset};

        #[derive(Reflect)]
        struct Contested;

        let mut world = setup_world(|_, registry| {
            registry.register::<Contested>();
            set_script_namespace_if_unset::<Contested>(registry, "first");
            set_script_namespace_if_unset::<Contested>(registry, "second");
            // the same namespace again is fine
            set_script_namespace_if_unset::<Contested>(registry, "first");
        });
        let guard = make_guard(&mut world);
        let registry = guard.type_registry();
        let registry = registry.read();
        let namespace = registry
            .get(TypeId::of::<Contested>())
            .and_then(|r| r.data::<ScriptNamespace>())
            .unwrap();
        assert_eq!(namespace.0, "first");
    }

    #[test]
    fn script_event_observers_run_right_away_or_queue_when_context_is_busy() {
        use bevy_mod_scripting_asset::Language;

        let mut world = setup_world(|_, _| {});
        let runners = AppScriptCallbackRunners::default();
        let ran = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
        let r = ran.clone();
        let attachment = ScriptAttachment::StaticScript(Handle::default());
        let a = attachment.clone();
        runners.register(
            Language::Lua,
            Arc::new(move |_, _, label, _| {
                r.lock().push(label.to_owned());
                // pretend the context is busy for one of the callbacks
                Ok(vec![(
                    a.clone(),
                    if label == "busy_cb" {
                        Err(InteropError::context_busy("busy".to_owned()))
                    } else {
                        Ok(ScriptValue::Unit)
                    },
                )])
            }),
        );
        world.insert_resource(runners.clone());

        let guard = make_guard(&mut world);
        let event = guard
            .register_script_event("script.test", "E", false)
            .unwrap();
        for label in ["free_cb", "busy_cb"] {
            guard
                .add_script_event_observer(event.clone(), label.into(), attachment.clone())
                .unwrap();
        }
        guard
            .trigger_script_event(event, ScriptValue::Unit)
            .unwrap();

        // both were attempted right away (in unspecified order), only the busy one was queued
        let mut attempted = ran.lock().clone();
        attempted.sort();
        assert_eq!(attempted, vec!["busy_cb", "free_cb"]);
        assert_eq!(runners.pop_queued().unwrap().label, "busy_cb");
        assert!(!runners.has_queued());
    }

    #[test]
    fn script_registrations_need_valid_script_namespaces() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);

        for bad in [
            "game",
            "bevy_transform",
            "script",
            "script.",
            "script..a",
            "script.a b",
            "",
        ] {
            for result in [
                guard.register_script_component(bad, "C", false).map(|_| ()),
                guard.register_script_event(bad, "E", false).map(|_| ()),
            ] {
                let err = result.unwrap_err().to_string();
                assert!(err.contains("script"), "{bad}: {err}");
            }
        }
        let err = guard
            .register_script_component("game", "C", false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("must start with `script.`"), "{err}");

        // names cannot be empty or contain dots
        assert!(
            guard
                .register_script_component("script.a", "", false)
                .is_err()
        );
        assert!(
            guard
                .register_script_component("script.a", "x.y", false)
                .is_err()
        );
        assert!(
            guard
                .register_script_component("script.a.b_c", "X", false)
                .is_ok()
        );
    }

    #[test]
    fn script_registrations_are_unique_by_full_path() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);

        let a = guard
            .register_script_component("script.one", "Same", false)
            .unwrap();
        let b = guard
            .register_script_component("script.two", "Same", false)
            .unwrap();
        assert_ne!(
            a.component_id(),
            b.component_id(),
            "different namespaces, different components"
        );
        assert!(
            guard
                .register_script_component("script.one", "Same", false)
                .is_err()
        );

        // lookups work by full path only
        let by_path = guard.get_type_by_name("script.two.Same").unwrap().unwrap();
        assert_eq!(
            by_path.into_left().unwrap_err().component_id(),
            b.component_id()
        );
        assert!(guard.get_type_by_name("Same").unwrap().is_none());
        let registry = guard.component_registry();
        let registry = registry.read();
        assert!(registry.get("Same").is_none());
        assert_eq!(
            registry.get("script.two.Same").unwrap().namespace,
            "script.two"
        );
    }

    #[test]
    fn script_events_share_paths_with_components_and_exports() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);
        let owner = ScriptAttachment::StaticScript(Handle::default());

        guard
            .register_script_component("script.game", "Enemy", false)
            .unwrap();
        guard
            .register_script_event("script.game", "Hit", false)
            .unwrap();
        guard
            .register_script_export("script.game", "spawn", "spawn_impl".into(), owner.clone())
            .unwrap();

        // every kind is rejected on the paths of the other kinds
        assert!(
            guard
                .register_script_event("script.game", "Enemy", false)
                .is_err()
        );
        assert!(
            guard
                .register_script_event("script.game", "spawn", false)
                .is_err()
        );
        assert!(
            guard
                .register_script_component("script.game", "Hit", false)
                .is_err()
        );
        assert!(
            guard
                .register_script_export("script.game", "Hit", "hit_impl".into(), owner)
                .is_err()
        );

        let registry = guard.component_registry();
        let registry = registry.read();
        let events = registry.iter_events_in("script.game").collect::<Vec<_>>();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, "Hit");
        assert!(registry.iter_events_in("script").next().is_none());
    }

    #[test]
    fn register_script_event_duplicates_need_allow_existing() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);
        let first = guard
            .register_script_event("script.test", "Ev", false)
            .unwrap();
        let err = guard
            .register_script_event("script.test", "Ev", false)
            .unwrap_err();
        assert!(err.to_string().contains("allow_existing"), "{err}");
        let again = guard
            .register_script_event("script.test", "Ev", true)
            .unwrap();
        assert_eq!(first.name, again.name);
        // events do not take part in the type catalogue generation
        assert!(guard.trigger_script_event(first, ScriptValue::Unit).is_ok());
    }

    #[test]
    fn script_exports_are_unique_per_path_and_owned_by_one_script() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);
        let (a, b) = (guard.spawn().unwrap(), guard.spawn().unwrap());
        let owner_a = ScriptAttachment::EntityScript(a, Handle::default());
        let owner_b = ScriptAttachment::EntityScript(b, Handle::default());

        guard
            .register_script_export("script.game", "spawn", "spawn_impl".into(), owner_a.clone())
            .unwrap();
        // the same script exporting again replaces the export
        guard
            .register_script_export("script.game", "spawn", "other_impl".into(), owner_a)
            .unwrap();
        assert_eq!(
            guard
                .component_registry()
                .read()
                .get_export("script.game.spawn")
                .unwrap()
                .label,
            "other_impl"
        );

        // another script can't take it
        let err = guard
            .register_script_export("script.game", "spawn", "x".into(), owner_b.clone())
            .unwrap_err()
            .to_string();
        assert!(err.contains("already exported by script"), "{err}");

        // namespaces are validated like for components
        assert!(
            guard
                .register_script_export("game", "spawn", "x".into(), owner_b.clone())
                .is_err()
        );

        // exports and components cannot share a path, in both directions
        assert!(
            guard
                .register_script_component("script.game", "spawn", false)
                .is_err()
        );
        guard
            .register_script_component("script.game", "Enemy", false)
            .unwrap();
        assert!(
            guard
                .register_script_export("script.game", "Enemy", "x".into(), owner_b)
                .is_err()
        );

        // calling something which is not exported fails clearly
        let err = guard
            .call_script_export("script.game.nope", vec![])
            .unwrap_err()
            .to_string();
        assert!(err.contains("does not exist"), "{err}");
    }

    #[test]
    fn unloading_a_script_removes_its_exports_and_observers_only() {
        let mut world = setup_world(|_, _| {});
        world.insert_resource(AppScriptComponentRegistry::default());
        let (a, b, observers) = {
            let guard = make_guard(&mut world);
            let (a, b) = (guard.spawn().unwrap(), guard.spawn().unwrap());
            let owner_a = ScriptAttachment::EntityScript(a, Handle::default());
            let owner_b = ScriptAttachment::EntityScript(b, Handle::default());

            guard
                .register_script_export("script.game", "one", "f".into(), owner_a.clone())
                .unwrap();
            guard
                .register_script_export("script.game", "two", "f".into(), owner_b.clone())
                .unwrap();
            let event = guard
                .register_script_event("script.game", "Ev", false)
                .unwrap();
            let observers = [
                guard
                    .add_script_event_observer(event.clone(), "f".into(), owner_a)
                    .unwrap(),
                guard
                    .add_script_event_observer(event, "f".into(), owner_b)
                    .unwrap(),
            ];
            (a, b, observers)
        };

        crate::remove_script_registrations(
            &mut world,
            &ScriptAttachment::EntityScript(a, Handle::default()),
        );

        let registry = world.resource::<AppScriptComponentRegistry>().read();
        assert!(registry.get_export("script.game.one").is_none());
        assert!(registry.get_export("script.game.two").is_some());
        drop(registry);
        assert!(
            world.get_entity(observers[0]).is_err(),
            "the observer of the unloaded script is removed"
        );
        assert!(
            world.get_entity(observers[1]).is_ok(),
            "other scripts' observers stay"
        );
        let _ = b;
    }

    #[test]
    fn register_script_component_allow_existing_returns_existing() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);
        let first = guard
            .register_script_component("script.test", "MyDynComp", false)
            .unwrap();
        let err = guard
            .register_script_component("script.test", "MyDynComp", false)
            .unwrap_err();
        assert!(err.to_string().contains("allow_existing"), "{err}");

        let second = guard
            .register_script_component("script.test", "MyDynComp", true)
            .unwrap();
        assert_eq!(first.component_id(), second.component_id());

        // a fresh name is still registered normally with the flag set
        let other = guard
            .register_script_component("script.test", "OtherDynComp", true)
            .unwrap();
        assert_ne!(first.component_id(), other.component_id());
    }

    #[test]
    fn script_component_insert_moves_value_into_entity() {
        use bevy_reflect::structs::Struct;

        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);
        let registration = guard
            .register_script_component("script.test", "MyDynComp", false)
            .unwrap();
        let entity = guard.spawn().unwrap();

        let mut component = DynamicComponent::default();
        *component
            .field_mut("data")
            .and_then(|f| f.try_downcast_mut::<ScriptValue>())
            .unwrap() = ScriptValue::String("hello".into());
        registration
            .insert_into_entity(guard.clone(), entity, Box::new(component))
            .unwrap();

        let data = guard
            .with_world_mut(|world| {
                let ptr = world
                    .get_by_id(entity, registration.component_id())
                    .unwrap();
                // Safety: script components are always backed by `DynamicComponent`
                let component = unsafe { ptr.deref::<DynamicComponent>() };
                component
                    .field("data")
                    .and_then(|f| f.try_downcast_ref::<ScriptValue>())
                    .cloned()
            })
            .unwrap();
        assert!(matches!(data, Some(ScriptValue::String(s)) if s == "hello"));

        guard.despawn(entity).unwrap();
    }

    // ── bundles ───────────────────────────────────────────────────────────────

    fn native_bundle_reg(guard: &WorldAccessGuard<'_>) -> BundleType {
        BundleType::of(
            &guard.script_schema().unwrap().schema,
            type_index::<TestBundle>(guard),
        )
        .unwrap()
    }

    fn boxed<T: Reflect>(value: T) -> Box<dyn PartialReflect> {
        Box::new(value)
    }

    /// A copy of a value to pass by value, so the original can be passed again.
    fn copy(value: &dyn PartialReflect) -> Box<dyn PartialReflect> {
        value.reflect_clone().unwrap().into_partial_reflect()
    }

    #[test]
    fn native_bundle_insert_and_spawn() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);
        let registration = native_bundle_reg(&guard);
        let simple = comp_reg::<SimpleStruct>(&guard);

        let entity = guard.spawn().unwrap();
        let value = boxed(TestBundle {
            comp: CompWithDefaultAndComponentData("bundled".to_owned()),
            nested: TestNestedBundle::default(),
        });
        guard.insert_bundle(entity, registration, value).unwrap();
        let comp = guard
            .with_component::<CompWithDefaultAndComponentData, _, _>(entity, |c| {
                c.unwrap().0.clone()
            })
            .unwrap();
        assert_eq!(comp, "bundled");
        // nested bundles are inserted too
        assert!(guard.has_component(entity, simple.clone()).unwrap());

        let value = boxed(TestBundle::default());
        let spawned = guard.spawn_bundle(registration, value).unwrap();
        assert!(guard.has_component(spawned, simple).unwrap());
    }

    #[test]
    fn native_bundle_insert_rejects_other_types() {
        let mut world = setup_world(|_, _| {});
        let guard = make_guard(&mut world);
        let registration = native_bundle_reg(&guard);
        let entity = guard.spawn().unwrap();
        let value = boxed(SimpleStruct::default());
        assert!(guard.insert_bundle(entity, registration, value).is_err());
    }

    // ── query ─────────────────────────────────────────────────────────────────

    #[test]
    fn query_returns_only_matching_entities() {
        let mut world = setup_world(|_, _| {});
        ScriptSchema::freeze(&mut world);
        let guard = make_guard(&mut world);
        let _without = guard.spawn().unwrap();
        let reg = comp_reg::<CompWithDefaultAndComponentData>(&guard);
        let mut builder = ScriptQueryBuilder::new();
        builder.with_components(vec![reg]);

        let results = guard.query(builder).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(
            results[0].entity,
            CompWithDefaultAndComponentData::test_entity_id()
        );
    }

    // ── setup_cache_raw ───────────────────────────────────────────────────────

    #[test]
    fn setup_cache_raw_produces_functional_guard() {
        let mut world = setup_world(|_, _| {});
        let cache = WorldAccessGuard::setup_cache_raw(
            CurrentScriptAttachment::empty(),
            None,
            world
                .get_resource::<AppScheduleRegistry>()
                .cloned()
                .unwrap_or_default(),
            world
                .get_resource::<AppScriptComponentRegistry>()
                .cloned()
                .unwrap_or_default(),
            AppScriptCallbackRunners::default(),
        );
        let guard = WorldAccessGuard::new_exclusive(&mut world, cache);
        assert!(guard.spawn().is_ok());
    }

    /// Script observers deliver their callbacks through queued commands, so every operation
    /// which can trigger observers has to flush before it returns.
    mod observer_flushing {
        use super::*;
        use bevy_ecs::{
            component::Component,
            event::Event,
            lifecycle::{AddEvent, DespawnEvent, InsertEvent, RemoveEvent},
            reflect::{ReflectComponent, ReflectEvent},
        };
        use bevy_mod_scripting_asset::Language;
        use bevy_reflect::prelude::ReflectDefault;

        #[derive(Component, Reflect, Default)]
        #[reflect(Component, Default)]
        struct ObsComp;

        #[derive(Event, Reflect, Clone)]
        #[reflect(Event)]
        struct ObsEvent;

        struct Fixture {
            world: World,
            counts: Arc<parking_lot::Mutex<std::collections::HashMap<String, usize>>>,
            runners: AppScriptCallbackRunners,
        }

        fn fixture() -> Fixture {
            let mut world = setup_world(|world, registry| {
                world.register_component::<ObsComp>();
                registry.register::<ObsComp>();
                registry.register::<ObsEvent>();
                registry.register::<AddEvent>();
                registry.register_type_data::<AddEvent, ReflectEvent>();
                registry.register::<InsertEvent>();
                registry.register_type_data::<InsertEvent, ReflectEvent>();
                registry.register::<RemoveEvent>();
                registry.register_type_data::<RemoveEvent, ReflectEvent>();
                registry.register::<DespawnEvent>();
                registry.register_type_data::<DespawnEvent, ReflectEvent>();
            });
            let runners = AppScriptCallbackRunners::default();
            let counts = Arc::new(parking_lot::Mutex::new(std::collections::HashMap::<
                String,
                usize,
            >::new()));
            let (c, attachment) = (
                counts.clone(),
                ScriptAttachment::StaticScript(Handle::default()),
            );
            runners.register(
                Language::Lua,
                Arc::new(move |_, _, label, _| {
                    *c.lock().entry(label.to_owned()).or_insert(0) += 1;
                    Ok(vec![(attachment.clone(), Ok(ScriptValue::Unit))])
                }),
            );
            world.insert_resource(runners.clone());
            // observers pass their events as references of the schema
            ScriptSchema::freeze(&mut world);
            Fixture {
                world,
                counts,
                runners,
            }
        }

        impl Fixture {
            fn count(&self, label: &str) -> usize {
                self.counts.lock().get(label).copied().unwrap_or(0)
            }
        }

        fn observe<T: 'static>(guard: &WorldGuard, label: &str, comp: &ComponentType) {
            guard
                .add_script_observer(
                    TypeId::of::<T>(),
                    vec![comp.clone()],
                    vec![],
                    label.to_owned(),
                    ScriptAttachment::StaticScript(Handle::default()),
                )
                .unwrap();
        }

        #[test]
        fn operations_flush_script_observer_callbacks() {
            let mut f = fixture();
            let counts = f.counts.clone();
            let count = move |l: &str| counts.lock().get(l).copied().unwrap_or(0);
            let guard = make_guard(&mut f.world);
            let comp = comp_reg::<ObsComp>(&guard);
            observe::<AddEvent>(&guard, "add", &comp);
            observe::<InsertEvent>(&guard, "insert", &comp);
            observe::<RemoveEvent>(&guard, "remove", &comp);
            observe::<DespawnEvent>(&guard, "despawn", &comp);

            let entity = guard.spawn().unwrap();
            guard.add_default_component(entity, comp.clone()).unwrap();
            assert_eq!(count("add"), 1, "add_default_component");
            assert_eq!(count("insert"), 1, "add_default_component insert");

            guard.remove_component(entity, comp.clone()).unwrap();
            assert_eq!(count("remove"), 1, "remove_component");

            guard.add_default_component(entity, comp.clone()).unwrap();
            guard.despawn(entity).unwrap();
            assert_eq!(count("despawn"), 1, "despawn");

            let parent = guard.spawn().unwrap();
            let child = guard.spawn().unwrap();
            guard.add_default_component(child, comp.clone()).unwrap();
            guard.insert_children(parent, 0, &[child]).unwrap();
            guard.despawn_recursive(parent).unwrap();
            assert_eq!(count("despawn"), 2, "despawn_recursive");
            assert!(!f.runners.has_queued());
        }

        #[test]
        fn trigger_event_flushes_script_observer_callbacks() {
            let mut f = fixture();
            let guard = make_guard(&mut f.world);
            let registration = TypeId::of::<ObsEvent>();
            guard
                .add_script_observer(
                    registration,
                    vec![],
                    vec![],
                    "event".to_owned(),
                    ScriptAttachment::StaticScript(Handle::default()),
                )
                .unwrap();
            let reference = Box::new(ObsEvent);
            guard
                .trigger_event(registration, copy(reference.as_ref()))
                .unwrap();
            drop(guard);
            assert_eq!(f.count("event"), 1, "trigger_event");
        }
    }

    mod reflected_dispatch {
        use super::*;
        use bevy_ecs::{
            event::Event,
            message::{Message, MessageCursor, Messages},
            observer::On,
            reflect::{ReflectEvent, ReflectMessage},
            system::ResMut,
        };
        use bevy_mod_scripting_world::WorldGuard;

        #[derive(Event, Reflect, Clone)]
        #[reflect(Event)]
        struct TestEvent {
            value: usize,
        }

        #[derive(Message, Reflect, Clone)]
        #[reflect(Message)]
        struct TestMessage {
            value: usize,
        }

        /// A reflected type with neither `ReflectEvent` nor `ReflectMessage` data
        #[derive(Reflect)]
        struct Plain {
            value: usize,
        }

        #[derive(bevy_ecs::resource::Resource, Default)]
        struct Seen(Vec<usize>);

        fn setup() -> World {
            let mut world = setup_world(|_, registry| {
                registry.register::<TestEvent>();
                registry.register::<TestMessage>();
                registry.register::<Plain>();
            });
            world.init_resource::<Seen>();
            world.init_resource::<Messages<TestMessage>>();
            world.add_observer(|e: On<TestEvent>, mut seen: ResMut<Seen>| {
                seen.0.push(e.value);
            });
            world
        }

        fn registration<T: 'static>(_: &WorldGuard) -> TypeId {
            TypeId::of::<T>()
        }

        #[test]
        fn trigger_event_runs_observers_before_returning() {
            let mut world = setup();
            let cache = WorldAccessGuard::setup_cache(&world, CurrentScriptAttachment::empty());
            {
                let guard = WorldAccessGuard::new_exclusive(&mut world, cache);
                let reference = boxed(TestEvent { value: 7 });
                guard
                    .trigger_event(registration::<TestEvent>(&guard), copy(reference.as_ref()))
                    .unwrap();
                // the script's value is untouched, it can be triggered again
                guard
                    .trigger_event(registration::<TestEvent>(&guard), copy(reference.as_ref()))
                    .unwrap();
            }
            assert_eq!(world.resource::<Seen>().0, vec![7, 7]);
        }

        #[test]
        fn write_message_is_readable_by_message_readers() {
            let mut world = setup();
            let cache = WorldAccessGuard::setup_cache(&world, CurrentScriptAttachment::empty());
            {
                let guard = WorldAccessGuard::new_exclusive(&mut world, cache);
                let reference = boxed(TestMessage { value: 3 });
                guard
                    .write_message(
                        registration::<TestMessage>(&guard),
                        copy(reference.as_ref()),
                    )
                    .unwrap();
            }
            let messages = world.resource::<Messages<TestMessage>>();
            let mut cursor = MessageCursor::<TestMessage>::default();
            let read: Vec<_> = cursor.read(messages).map(|m| m.value).collect();
            assert_eq!(read, vec![3]);
        }

        #[test]
        fn missing_type_data_is_an_error() {
            let mut world = setup();
            let cache = WorldAccessGuard::setup_cache(&world, CurrentScriptAttachment::empty());
            let guard = WorldAccessGuard::new_exclusive(&mut world, cache);
            let reference = boxed(Plain { value: 1 });
            let registration = registration::<Plain>(&guard);

            let error = guard
                .trigger_event(registration, copy(reference.as_ref()))
                .unwrap_err();
            assert!(error.to_string().contains("ReflectEvent"), "{error}");
            let error = guard
                .write_message(registration, copy(reference.as_ref()))
                .unwrap_err();
            assert!(error.to_string().contains("ReflectMessage"), "{error}");
        }

        #[test]
        fn value_of_wrong_type_is_rejected() {
            let mut world = setup();
            let cache = WorldAccessGuard::setup_cache(&world, CurrentScriptAttachment::empty());
            let guard = WorldAccessGuard::new_exclusive(&mut world, cache);
            let reference = boxed(TestMessage { value: 1 });

            assert!(
                guard
                    .trigger_event(registration::<TestEvent>(&guard), copy(reference.as_ref()))
                    .is_err()
            );
        }

        #[test]
        fn cannot_trigger_while_other_access_is_held() {
            let mut world = setup();
            let cache = WorldAccessGuard::setup_cache(&world, CurrentScriptAttachment::empty());
            let guard = WorldAccessGuard::new_exclusive(&mut world, cache);
            let reference = boxed(TestEvent { value: 1 });
            let registration = registration::<TestEvent>(&guard);

            let nested = guard
                .with_read_access(bevy_mod_scripting_world::WorldAccessRange::Global, || {
                    guard.trigger_event(registration, copy(reference.as_ref()))
                });
            assert!(matches!(nested, Ok(Err(_))));
            // the failed attempt must not leak any claim
            assert!(
                guard
                    .trigger_event(registration, copy(reference.as_ref()))
                    .is_ok()
            );
        }

        #[test]
        fn commands_queued_by_observers_are_applied_before_trigger_event_returns() {
            let mut world = setup();
            world.add_observer(
                |e: On<TestEvent>, mut commands: bevy_ecs::system::Commands| {
                    let value = e.value;
                    commands.queue(move |world: &mut World| {
                        world.resource_mut::<Seen>().0.push(value + 100);
                    });
                },
            );
            // like the structural operations (which flush as bevy does for them), triggering flushes,
            // so that script observers (which deliver their callbacks via commands) run before it returns
            {
                let cache = WorldAccessGuard::setup_cache(&world, CurrentScriptAttachment::empty());
                let guard = WorldAccessGuard::new_exclusive(&mut world, cache);
                let reference = boxed(TestEvent { value: 1 });
                guard
                    .trigger_event(registration::<TestEvent>(&guard), copy(reference.as_ref()))
                    .unwrap();
            }
            assert_eq!(world.resource::<Seen>().0, vec![1, 101]);
        }

        #[test]
        fn custom_type_data_is_exposed() {
            // sanity check the bevy side of the contract these bindings rely on
            let world = setup();
            let registry = world
                .resource::<bevy_ecs::reflect::AppTypeRegistry>()
                .read();
            let reg = registry.get(TypeId::of::<TestEvent>()).unwrap();
            assert!(reg.data::<ReflectEvent>().is_some());
            assert!(reg.data::<ReflectMessage>().is_none());
        }
    }
}
