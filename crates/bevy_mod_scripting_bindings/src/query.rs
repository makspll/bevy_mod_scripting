//! Utilities for querying the world.

use bevy_ecs::{ptr::OwningPtr, query::QueryBuilder};
use bevy_mod_scripting_world::WorldGuard;

use super::DynamicComponent;
use crate::{PartialReflectExt, ReflectNoConstructor, WorldExtensions, error::CallError};
use ::{
    bevy_ecs::{
        change_detection::Tick,
        component::{Component, ComponentId},
        entity::Entity,
        query::{QueryData, QueryState},
        reflect::{ReflectBundle, ReflectComponent, ReflectFromWorld, ReflectResource},
        world::{World, unsafe_world_cell::UnsafeEntityCell},
    },
    bevy_reflect::{
        PartialReflect, Reflect, ReflectFromReflect, TypeRegistration, TypeRegistry,
        std_traits::ReflectDefault,
    },
};
use bevy_mod_scripting_call::{Arg, Frame, FromArg, IntoSink, ScriptTypeDescriptor, Sink, V};
use bevy_mod_scripting_reference::Reference;
use bevy_mod_scripting_schema::{Schema, TypeIndex};
use std::{any::TypeId, sync::Arc};

/// The script namespace of a type: the one set with [`ScriptNamespace`](crate::ScriptNamespace) type data if any,
/// otherwise the name of the crate defining the type, or the empty string (the root namespace) for types without one,
/// such as primitives.
pub fn type_namespace(registration: &TypeRegistration) -> &str {
    match registration.data::<crate::ScriptNamespace>() {
        Some(namespace) => namespace.0.as_ref(),
        None => registration
            .type_info()
            .type_path_table()
            .crate_name()
            .unwrap_or(""),
    }
}

/// The Rust type of the table `type_index` and its component id, if it's a component (resources are components).
fn component_of(schema: &Schema, type_index: TypeIndex) -> Result<(TypeId, ComponentId), CallError> {
    let table = schema
        .type_table(type_index)
        .ok_or(CallError::str("the type is not in the schema"))?;
    let type_id = table
        .type_id()
        .ok_or(CallError::str("the type is not a Rust type"))?;
    let component_id = table
        .component_id
        .ok_or_else(|| CallError::missing_type_data(type_id, "ReflectComponent".to_owned()))?;
    Ok((type_id, component_id))
}

/// A type that's a component, as functions working with components take it, i.e. `transform.Transform` in
/// `world.get_component(entity, transform.Transform)`.
///
/// Scripts pass Rust components as the type itself, a `ScriptValue::Type`. Components registered by scripts all share
/// the Rust type [`DynamicComponent`], so they're passed as a reference to the `ComponentType` registering them returned.
///
/// Opaque with private fields: world accessors trust that `component_id` is the component of `type_id`.
#[derive(Clone, Reflect, Debug)]
#[reflect(opaque, NoConstructor)]
pub struct ComponentType {
    type_index: TypeIndex,
    type_id: TypeId,
    component_id: ComponentId,
    /// The full path of a component registered by a script, i.e. `script.game.Enemy`
    script_path: Option<Arc<str>>,
}

/// A type that's a resource, as functions working with resources take it, i.e. `time.Time` in
/// `world.get_resource(time.Time)`. Scripts pass the type itself, a `ScriptValue::Type`.
///
/// Opaque with private fields: world accessors trust that `resource_id` is the resource of `type_id`.
#[derive(Clone, Copy, Reflect, Debug)]
#[reflect(opaque, NoConstructor)]
pub struct ResourceType {
    type_index: TypeIndex,
    type_id: TypeId,
    resource_id: ComponentId,
}

/// A type that's a bundle, i.e. a type with `ReflectBundle` type data. Scripts pass the type itself, a
/// `ScriptValue::Type`.
#[derive(Clone, Copy, Reflect, Debug)]
#[reflect(opaque, NoConstructor)]
pub struct BundleType {
    type_index: TypeIndex,
    type_id: TypeId,
}

#[profiling::all_functions]
impl ResourceType {
    /// The resource `type_index` is, if its type has `ReflectResource` type data.
    pub fn of(
        schema: &Schema,
        type_registry: &TypeRegistry,
        type_index: TypeIndex,
    ) -> Result<Self, CallError> {
        let (type_id, resource_id) = component_of(schema, type_index)?;
        if type_registry.get_type_data::<ReflectResource>(type_id).is_none() {
            return Err(CallError::missing_type_data(
                type_id,
                "ReflectResource".to_owned(),
            ));
        }
        Ok(Self {
            type_index,
            type_id,
            resource_id,
        })
    }

    /// Returns the [`ComponentId`] of the resource.
    #[inline(always)]
    pub fn resource_id(&self) -> ComponentId {
        self.resource_id
    }

    /// The Rust type of the resource
    pub fn type_id(&self) -> TypeId {
        self.type_id
    }
}

#[profiling::all_functions]
impl ComponentType {
    /// The Rust component `type_index` is, from its table.
    pub fn of(schema: &Schema, type_index: TypeIndex) -> Result<Self, CallError> {
        let (type_id, component_id) = component_of(schema, type_index)?;
        Ok(Self {
            type_index,
            type_id,
            component_id,
            script_path: None,
        })
    }

    /// The component `C`.
    pub fn of_type<C: Component>(schema: &Schema) -> Result<Self, CallError> {
        Self::of(schema, type_index_of::<C>(schema)?)
    }

    /// A component registered by a script, backed by [`DynamicComponent`].
    ///
    /// # Safety
    /// In every world this is used with, `component_id` must either be unused or be a component backed by
    /// [`DynamicComponent`].
    pub(crate) unsafe fn script_component(
        schema: &Schema,
        component_id: ComponentId,
        path: &str,
    ) -> Result<Self, CallError> {
        Ok(Self {
            type_index: type_index_of::<DynamicComponent>(schema)?,
            type_id: TypeId::of::<DynamicComponent>(),
            component_id,
            script_path: Some(path.into()),
        })
    }

    /// The full path of a component registered by a script, i.e. `script.game.Enemy`, `None` for Rust components.
    pub fn script_path(&self) -> Option<&str> {
        self.script_path.as_deref()
    }

    /// Whether the component was registered by a script
    pub fn is_script_component(&self) -> bool {
        self.script_path.is_some()
    }

    /// Returns the [`ComponentId`] of the component.
    #[inline(always)]
    pub fn component_id(&self) -> ComponentId {
        self.component_id
    }

    /// The Rust type of the component, [`DynamicComponent`] for components registered by scripts
    pub fn type_id(&self) -> TypeId {
        self.type_id
    }

    /// Removes an instance of this component from the given entity
    pub fn remove_from_entity(&self, world: WorldGuard, entity: Entity) -> Result<(), CallError> {
        world.with_world_mut(|world| {
            let mut entity = world
                .get_entity_mut(entity)
                .map_err(|_| CallError::missing_entity(entity))?;
            entity.remove_by_id(self.component_id);
            Ok(())
        })?
    }

    /// Inserts an instance of this component into the given entity
    ///
    /// Requires whole world access
    pub fn insert_into_entity(
        &self,
        world: WorldGuard,
        entity: Entity,
        instance: Box<dyn Reflect>,
    ) -> Result<(), CallError> {
        if self.is_script_component() {
            // if dynamic we already know the type i.e. `ScriptComponent`
            // so we can just insert it

            world.with_world_mut(|world| {
                let mut entity = world
                    .get_entity_mut(entity)
                    .map_err(|_| CallError::missing_entity(entity))?;
                let cast = instance.downcast::<DynamicComponent>().map_err(|v| {
                    CallError::type_mismatch(TypeId::of::<DynamicComponent>(), Some(v.type_id()))
                })?;
                // move the value out of the box so its allocation is freed, `OwningPtr::make` ensures
                // the value itself is not dropped here, as ownership passes to the world
                OwningPtr::make(*cast, |owning_ptr| {
                    // Safety:
                    // - the pointer points to a valid `DynamicComponent`, the type backing all script components
                    // - TODO: do we need to check if ComponentId is from this world? How?
                    unsafe { entity.insert_by_id(self.component_id, owning_ptr) };
                });
                Ok(())
            })?
        } else {
            //  TODO: this shouldn't need entire world access it feels
            let type_registry = world.type_registry();
            let component_data = type_registry
                .read()
                .get_type_data::<ReflectComponent>(self.type_id)
                .cloned()
                .ok_or_else(|| {
                    CallError::missing_type_data(self.type_id, "ReflectComponent".to_owned())
                })?;
            world.with_world_mut(|world| {
                let mut entity = world
                    .get_entity_mut(entity)
                    .map_err(|_| CallError::missing_entity(entity))?;
                {
                    let registry = type_registry.read();
                    component_data.insert(&mut entity, instance.as_partial_reflect(), &registry);
                }
                Ok(())
            })?
        }
    }
}

#[profiling::all_functions]
impl BundleType {
    /// The bundle `type_index` is, if its type has `ReflectBundle` type data.
    pub fn of(
        schema: &Schema,
        type_registry: &TypeRegistry,
        type_index: TypeIndex,
    ) -> Result<Self, CallError> {
        let type_id = crate::rust_type_id(schema, type_index)?;
        if type_registry.get_type_data::<ReflectBundle>(type_id).is_none() {
            return Err(CallError::missing_type_data(
                type_id,
                "ReflectBundle".to_owned(),
            ));
        }
        Ok(Self {
            type_index,
            type_id,
        })
    }

    /// The Rust type of the bundle
    pub fn type_id(&self) -> TypeId {
        self.type_id
    }

    /// Converts a value (possibly dynamic) into a value which can be inserted as this bundle.
    pub fn instance_from_reflect(
        &self,
        world: WorldGuard,
        instance: Box<dyn PartialReflect>,
    ) -> Result<Box<dyn Reflect>, CallError> {
        let instance = match instance.try_into_reflect() {
            Ok(instance) if instance.as_any().type_id() == self.type_id => instance,
            Ok(instance) => {
                <dyn PartialReflect>::from_reflect(instance.as_partial_reflect(), world)?
            }
            Err(instance) => <dyn PartialReflect>::from_reflect(instance.as_ref(), world)?,
        };
        Ok(instance)
    }

    /// Inserts an instance of this bundle into the given entity, all components at once.
    ///
    /// Requires whole world access
    pub fn insert_into_entity(
        &self,
        world: WorldGuard,
        entity: Entity,
        instance: Box<dyn Reflect>,
    ) -> Result<(), CallError> {
        if instance.as_any().type_id() != self.type_id {
            return Err(CallError::type_mismatch(
                self.type_id,
                Some(instance.as_any().type_id()),
            ));
        }
        let type_registry = world.type_registry();
        let reflect_bundle = {
            let registry = type_registry.read();
            let registration = registry.get(self.type_id).ok_or_else(|| {
                CallError::missing_type_data(self.type_id, "ReflectBundle".to_owned())
            })?;
            // `ReflectBundle::insert` panics if it cannot construct the bundle from the value
            if registration.data::<ReflectFromReflect>().is_none()
                && registration.data::<ReflectDefault>().is_none()
                && registration.data::<ReflectFromWorld>().is_none()
            {
                return Err(CallError::missing_type_data(
                    self.type_id,
                    "ReflectFromReflect, ReflectDefault or ReflectFromWorld".to_owned(),
                ));
            }
            registration.data::<ReflectBundle>().cloned().ok_or_else(|| {
                CallError::missing_type_data(self.type_id, "ReflectBundle".to_owned())
            })?
        };
        world.with_world_mut(|world| {
            let mut entity = world
                .get_entity_mut(entity)
                .map_err(|_| CallError::missing_entity(entity))?;
            let registry = type_registry.read();
            reflect_bundle.insert(&mut entity, instance.as_partial_reflect(), &registry);
            Ok(())
        })?
    }
}

/// The type index of `T`, or an error naming it.
fn type_index_of<T: 'static>(schema: &Schema) -> Result<TypeIndex, CallError> {
    schema
        .type_index_of(TypeId::of::<T>())
        .ok_or(CallError::NoTypeTable(std::any::type_name::<T>()))
}

/// Resources and bundles are passed as the type: `Arg::Type`, written as one.
macro_rules! impl_type_arg {
    ($ty:ty, $of:expr) => {
        impl FromArg for $ty {
            type Resolved = ();

            unsafe fn resolve(_: &Schema) -> Result<(), CallError> {
                Ok(())
            }

            unsafe fn from_arg(arg: Arg<'_>, _: (), frame: &Frame<'_>) -> Result<Self, CallError> {
                let Arg::Type(type_index) = arg else {
                    return Err(CallError::mismatch::<Self>(arg.kind()));
                };
                let of: fn(&Frame<'_>, TypeIndex) -> Result<Self, CallError> = $of;
                of(frame, type_index)
            }

            fn script_type() -> ScriptTypeDescriptor {
                ScriptTypeDescriptor::Type
            }
        }

        impl IntoSink for $ty {
            type Resolved = ();

            unsafe fn resolve(_: &Schema) -> Result<(), CallError> {
                Ok(())
            }

            unsafe fn into_sink(
                self,
                _: (),
                sink: &mut dyn Sink,
                _: &Frame<'_>,
            ) -> Result<(), CallError> {
                sink.type_index(self.type_index);
                Ok(())
            }

            fn script_type() -> ScriptTypeDescriptor {
                ScriptTypeDescriptor::Type
            }
        }
    };
}

impl_type_arg!(ResourceType, |frame, type_index| ResourceType::of(
    frame.schema()?,
    &frame.world()?.type_registry().read(),
    type_index
));
impl_type_arg!(BundleType, |frame, type_index| BundleType::of(
    frame.schema()?,
    &frame.world()?.type_registry().read(),
    type_index
));

/// Rust components are passed as the type, components registered by scripts as a reference to their `ComponentType`.
impl FromArg for ComponentType {
    type Resolved = <V<ComponentType> as FromArg>::Resolved;

    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, CallError> {
        // SAFETY: the caller's guarantee
        unsafe { <V<ComponentType> as FromArg>::resolve(schema) }
    }

    unsafe fn from_arg(
        arg: Arg<'_>,
        resolved: Self::Resolved,
        frame: &Frame<'_>,
    ) -> Result<Self, CallError> {
        match arg {
            Arg::Type(type_index) => Self::of(frame.schema()?, type_index),
            // SAFETY: the caller's guarantee
            arg => unsafe { <V<ComponentType> as FromArg>::from_arg(arg, resolved, frame) }
                .map(V::into_inner),
        }
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Type
    }
}

impl IntoSink for ComponentType {
    type Resolved = <V<ComponentType> as IntoSink>::Resolved;

    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, CallError> {
        // SAFETY: the caller's guarantee
        unsafe { <V<ComponentType> as IntoSink>::resolve(schema) }
    }

    unsafe fn into_sink(
        self,
        resolved: Self::Resolved,
        sink: &mut dyn Sink,
        frame: &Frame<'_>,
    ) -> Result<(), CallError> {
        if !self.is_script_component() {
            sink.type_index(self.type_index);
            return Ok(());
        }
        // SAFETY: the caller's guarantee
        unsafe { V(self).into_sink(resolved, sink, frame) }
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Type
    }
}

/// How [`ScriptQueryBuilder::as_query_state`] declares the accesses of the query.
///
/// Read and written components match the same entities, the difference is only in the access the query reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryAccess {
    /// Every component is declared as read, for finding the matching entities, i.e. with
    /// [`bevy_ecs::query::QueryState::iter`] on a `&World`, while the actual component accesses are claimed through
    /// the world guard.
    ///
    /// The query state must not be used to write components, or have its access reported to the scheduler.
    MatchOnly,
    /// The written components are declared as written, for queries whose access is reported to the scheduler,
    /// i.e. the queries of script systems.
    Declared,
}

#[derive(Clone, Default, Reflect)]
#[reflect(opaque)]
/// The query builder is used to build ECS queries which retrieve spefific components filtered by specific conditions.
///
/// For example:
/// ```rust,ignore
/// builder.component(componentA)
///     .component(componentB)
///     .with(componentC)
///     .without(componentD)  
/// ```
///
/// Will retrieve entities which:
/// - Have componentA
/// - Have componentB
/// - Have componentC
/// - Do not have componentD
///
/// As well as references to components:
/// - componentA
/// - componentB
pub struct ScriptQueryBuilder {
    /// The components to query for.
    pub components: Vec<ComponentType>,
    /// Whether each of the components is written, components without an entry are written.
    writes: Vec<bool>,
    /// Whether each of the components is optional, components without an entry are required.
    optionals: Vec<bool>,
    /// Components that must be present.
    pub with: Vec<ComponentType>,
    /// Components that must not be present.
    pub without: Vec<ComponentType>,
    /// Components that must have been added since the last run (of the system, or of the app's update outside systems).
    pub added: Vec<ComponentType>,
    /// Components that must have been changed since the last run (of the system, or of the app's update outside systems).
    pub changed: Vec<ComponentType>,
}

#[profiling::all_functions]
impl ScriptQueryBuilder {
    /// Creates an empty query builder
    pub fn new() -> Self {
        Default::default()
    }

    /// Adds components to the query, which can be read and written.
    pub fn components(&mut self, components: Vec<ComponentType>) -> &mut Self {
        for component in components {
            self.component(component);
        }
        self
    }
    /// Adds a component to the query, which can be read and written.
    pub fn component(&mut self, component: ComponentType) -> &mut Self {
        self.push_component(component, true, false)
    }

    /// Adds a component to the query, which can only be read.
    ///
    /// Systems reading a component can run in parallel with each other.
    pub fn component_read(&mut self, component: ComponentType) -> &mut Self {
        self.push_component(component, false, false)
    }

    /// Adds a component to the query which entities don't need to have, which can be read and written.
    pub fn optional(&mut self, component: ComponentType) -> &mut Self {
        self.push_component(component, true, true)
    }

    /// Adds a component to the query which entities don't need to have, which can only be read.
    pub fn optional_read(&mut self, component: ComponentType) -> &mut Self {
        self.push_component(component, false, true)
    }

    fn push_component(
        &mut self,
        component: ComponentType,
        write: bool,
        optional: bool,
    ) -> &mut Self {
        // components pushed to the public field directly are written and required
        self.writes.resize(self.components.len(), true);
        self.optionals.resize(self.components.len(), false);
        self.components.push(component);
        self.writes.push(write);
        self.optionals.push(optional);
        self
    }

    /// Returns true if the component at the given index of [`Self::components`] is written
    pub fn is_written(&self, index: usize) -> bool {
        self.writes.get(index).copied().unwrap_or(true)
    }

    /// Returns true if the component at the given index of [`Self::components`] is optional
    pub fn is_optional(&self, index: usize) -> bool {
        self.optionals.get(index).copied().unwrap_or(false)
    }

    /// Only matches entities whose component was added since the last run, see [`Self::added`]
    pub fn added_component(&mut self, component: ComponentType) -> &mut Self {
        self.added.push(component);
        self
    }

    /// Only matches entities whose component was changed since the last run, see [`Self::changed`]
    pub fn changed_component(&mut self, component: ComponentType) -> &mut Self {
        self.changed.push(component);
        self
    }

    /// The components the query accesses, and whether it writes them:
    /// the retrieved ones, and the ones whose changes it checks (read)
    pub fn accessed_components(&self) -> impl Iterator<Item = (ComponentId, bool)> + '_ {
        self.components
            .iter()
            .enumerate()
            .map(|(index, c)| (c.component_id(), self.is_written(index)))
            .chain(
                self.added
                    .iter()
                    .chain(&self.changed)
                    .map(|c| (c.component_id(), false)),
            )
    }

    /// Builds the result for an entity matched by the query state from [`Self::as_query_state`],
    /// or returns `None` if it doesn't pass the [`Self::added`] and [`Self::changed`] filters, which query states can't express.
    ///
    /// Absent optional components are `None`.
    ///
    /// # Safety
    /// The caller must be allowed to read the change ticks of the components in the [`Self::added`] and [`Self::changed`] filters
    pub unsafe fn result_for(
        &self,
        schema: &Schema,
        entity: UnsafeEntityCell,
        last_run: Tick,
        this_run: Tick,
    ) -> Option<ScriptQueryResult> {
        // Safety: the caller can read the ticks
        let ticks = |c: &ComponentType| unsafe {
            entity.get_change_ticks_by_id(c.component_id())
        };
        let passes = self
            .added
            .iter()
            .all(|c| ticks(c).is_some_and(|t| t.is_added(last_run, this_run)))
            && self
                .changed
                .iter()
                .all(|c| ticks(c).is_some_and(|t| t.is_changed(last_run, this_run)));
        if !passes {
            return None;
        }

        let components = self
            .components
            .iter()
            .enumerate()
            .map(|(index, c)| {
                (!self.is_optional(index) || entity.contains_id(c.component_id()))
                    .then(|| {
                        // Safety: the type and component id come from the same `ComponentType`
                        unsafe {
                            Reference::component_by_id(
                                entity.id(),
                                c.component_id(),
                                c.type_id(),
                                schema,
                            )
                        }
                    })
                    .transpose()
            })
            .collect::<Result<_, _>>()
            .ok()?;
        Some(ScriptQueryResult {
            entity: entity.id(),
            components,
        })
    }

    /// Adds components to the query that must be present.
    pub fn with_components(&mut self, with: Vec<ComponentType>) -> &mut Self {
        self.with.extend(with);
        self
    }

    /// Adds a component to the query that must be present.
    pub fn with_component(&mut self, with: ComponentType) -> &mut Self {
        self.with.push(with);
        self
    }

    /// Adds components to the query that must not be present.
    pub fn without_components(&mut self, without: Vec<ComponentType>) -> &mut Self {
        self.without.extend(without);
        self
    }

    /// Adds a component to the query that must not be present.
    pub fn without_component(&mut self, without: ComponentType) -> &mut Self {
        self.without.push(without);
        self
    }

    /// Builds the query into a query state, declaring its component accesses as given by `access`.
    pub fn as_query_state<Q: QueryData>(
        &self,
        world: &mut World,
        access: QueryAccess,
    ) -> QueryState<Q> {
        let mut dynamic_query = QueryBuilder::<Q>::new(world);
        // we don't actually want to fetch the data for components now, only figure out
        // which entities match the query, and declare the access
        for (index, c) in self.components.iter().enumerate() {
            let write = access == QueryAccess::Declared && self.is_written(index);
            let id = c.component_id();
            if self.is_optional(index) {
                dynamic_query.optional(|optional| {
                    if write {
                        optional.mut_id(id);
                    } else {
                        optional.ref_id(id);
                    }
                });
            } else if write {
                dynamic_query.mut_id(id);
            } else {
                dynamic_query.ref_id(id);
            }
        }

        // change filters read the components' ticks, and imply the components are present
        for c in self.added.iter().chain(&self.changed) {
            let id = c.component_id();
            dynamic_query.with_id(id);
            let retrieved = self
                .components
                .iter()
                .enumerate()
                .any(|(index, other)| other.component_id() == id && !self.is_optional(index));
            if !retrieved {
                dynamic_query.ref_id(id);
            }
        }

        for w in &self.with {
            dynamic_query.with_id(w.component_id());
        }

        for without_id in &self.without {
            dynamic_query.without_id(without_id.component_id());
        }

        dynamic_query.build()
    }
}

#[derive(Clone, Reflect)]
#[reflect(opaque, NoConstructor)]
/// A result from a query.
///
/// Scripts receive it as a plain list, the entity followed by the components in the order they were added to the query,
/// i.e. `{entity, a, b}` in Lua, with nil for absent optional components. Nothing is allocated for the result itself.
pub struct ScriptQueryResult {
    /// The entity that matched the query.
    pub entity: Entity,
    /// The components that matched the query, `None` for absent optional components.
    pub components: Vec<Option<Reference>>,
}

impl IntoSink for ScriptQueryResult {
    type Resolved = <V<Entity> as IntoSink>::Resolved;

    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, CallError> {
        // SAFETY: the caller's guarantee
        unsafe { <V<Entity> as IntoSink>::resolve(schema) }
    }

    unsafe fn into_sink(
        self,
        resolved: Self::Resolved,
        sink: &mut dyn Sink,
        frame: &Frame<'_>,
    ) -> Result<(), CallError> {
        let entity = self.entity;
        let mut components = self.components.into_iter();
        sink.list(components.len() + 1, &mut |list| {
            // SAFETY: the caller's guarantee
            list.push(&mut |sink| unsafe { V(entity).into_sink(resolved, sink, frame) })?;
            for component in components.by_ref() {
                list.push(&mut |sink| {
                    match component.clone() {
                        Some(component) => sink.reference(component),
                        None => sink.unit(),
                    }
                    Ok(())
                })?;
            }
            Ok(())
        })
    }

    fn script_type() -> ScriptTypeDescriptor {
        // the entity followed by the components
        ScriptTypeDescriptor::Tuple(vec![
            <V<Entity> as IntoSink>::script_type(),
            ScriptTypeDescriptor::Rest(Box::new(ScriptTypeDescriptor::Option(Box::new(
                ScriptTypeDescriptor::Reference,
            )))),
        ])
    }
}
