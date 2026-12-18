//! References kept by scripts.

use crate::{ReferenceError, ReflectAllocationId, ReflectBase};
use bevy_asset::{Asset, Assets, Handle, UntypedHandle};
use bevy_ecs::{
    component::{Component, ComponentId},
    entity::Entity,
    resource::Resource,
};
use bevy_mod_scripting_schema::{ElementKey, MemberKey, Place, PlaceError, Schema, TypeIndex};
use bevy_reflect::PartialReflect;
use std::any::{Any, TypeId};

/// The type index of `T`, or [`ReferenceError::NoTypeTable`].
fn type_index_of<T: 'static>(schema: &Schema) -> Result<TypeIndex, ReferenceError> {
    schema
        .type_index_of(TypeId::of::<T>())
        .ok_or(ReferenceError::NoTypeTable(std::any::type_name::<T>()))
}

/// A reference to a value in the world, owned: what scripts keep. Its place always starts at the root's type, so
/// reading it is sound; places only grow through [`Reference::field`] and [`Reference::element`], which keep that.
#[derive(Clone)]
pub struct Reference {
    base: ReflectBase,
    place: Place,
}

impl Reference {
    /// A reference to the value `place` reaches from `base`.
    ///
    /// # Safety
    /// `place` starts at the type of the value `base` is rooted in.
    pub unsafe fn new(base: ReflectBase, place: Place) -> Self {
        Self { base, place }
    }

    /// Allocates `value` for scripts, kept alive by the references to it.
    pub fn allocated<T: PartialReflect>(value: T, schema: &Schema) -> Result<Self, ReferenceError> {
        let type_index = type_index_of::<T>(schema)?;
        Ok(Self {
            base: ReflectBase::Owned(ReflectAllocationId::new(value)),
            place: Place::root(schema, type_index),
        })
    }

    /// Allocates a boxed value, see [`Reference::allocated`]. Its type is its concrete one: a dynamic stand-in (a
    /// `DynamicStruct`) is referenced as one, not as the type it represents.
    pub fn allocated_boxed(
        value: Box<dyn PartialReflect>,
        schema: &Schema,
    ) -> Result<Self, ReferenceError> {
        let type_index = value
            .try_as_reflect()
            .and_then(|value| schema.type_index_of((value as &dyn Any).type_id()))
            .ok_or(ReferenceError::NoTypeTable(
                "a dynamic or unregistered value",
            ))?;
        Ok(Self {
            base: ReflectBase::Owned(ReflectAllocationId::new_boxed(value)),
            place: Place::root(schema, type_index),
        })
    }

    /// The component `T` of `entity`. Whether the entity has it is only known when the reference is read.
    pub fn component<T: Component>(
        entity: Entity,
        schema: &Schema,
    ) -> Result<Self, ReferenceError> {
        let (type_index, component_id) = Self::schema_component::<T>(schema)?;
        Ok(Self {
            base: ReflectBase::Component(entity, component_id),
            place: Place::root(schema, type_index),
        })
    }

    /// The resource `T`.
    pub fn resource<T: Resource>(schema: &Schema) -> Result<Self, ReferenceError> {
        let (type_index, component_id) = Self::schema_component::<T>(schema)?;
        Ok(Self {
            base: ReflectBase::Resource(component_id),
            place: Place::root(schema, type_index),
        })
    }

    /// The component `component_id` of `entity`, whose values are of the Rust type `type_id` (for script components,
    /// whose ids aren't their type's).
    ///
    /// # Safety
    /// The values of `component_id` are of the type `type_id`.
    pub unsafe fn component_by_id(
        entity: Entity,
        component_id: ComponentId,
        type_id: TypeId,
        schema: &Schema,
    ) -> Result<Self, ReferenceError> {
        let type_index = schema
            .type_index_of(type_id)
            .ok_or(ReferenceError::NoTypeTable("a component"))?;
        Ok(Self {
            base: ReflectBase::Component(entity, component_id),
            place: Place::root(schema, type_index),
        })
    }

    /// The resource `component_id`, whose value is of the Rust type `type_id`.
    ///
    /// # Safety
    /// The value of `component_id` is of the type `type_id`.
    pub unsafe fn resource_by_id(
        component_id: ComponentId,
        type_id: TypeId,
        schema: &Schema,
    ) -> Result<Self, ReferenceError> {
        let type_index = schema
            .type_index_of(type_id)
            .ok_or(ReferenceError::NoTypeTable("a resource"))?;
        Ok(Self {
            base: ReflectBase::Resource(component_id),
            place: Place::root(schema, type_index),
        })
    }

    /// The type index of `T` and its component id, both from its table.
    fn schema_component<T: 'static>(
        schema: &Schema,
    ) -> Result<(TypeIndex, ComponentId), ReferenceError> {
        let type_index = type_index_of::<T>(schema)?;
        let component_id = schema
            .type_table(type_index)
            .and_then(|table| table.component_id)
            .ok_or(ReferenceError::Unregistered(std::any::type_name::<T>()))?;
        Ok((type_index, component_id))
    }

    /// The asset of `handle`, in its `Assets<T>` resource.
    pub fn asset<T: Asset>(handle: Handle<T>, schema: &Schema) -> Result<Self, ReferenceError> {
        let type_index = type_index_of::<T>(schema)?;
        let assets_id = schema
            .type_table(type_index)
            .and_then(|table| table.assets_component_id)
            .ok_or(ReferenceError::Unregistered(
                std::any::type_name::<Assets<T>>(),
            ))?;
        Ok(Self {
            base: ReflectBase::Asset(handle.untyped(), assets_id),
            place: Place::root(schema, type_index),
        })
    }

    /// The asset of `handle`, whose assets are of the Rust type `type_id`, in its `Assets` resource.
    ///
    /// # Safety
    /// `handle` is a handle to assets of the type `type_id`.
    pub unsafe fn asset_by_id(
        handle: UntypedHandle,
        type_id: TypeId,
        schema: &Schema,
    ) -> Result<Self, ReferenceError> {
        let type_index = schema
            .type_index_of(type_id)
            .ok_or(ReferenceError::NoTypeTable("an asset"))?;
        let assets_id = schema
            .type_table(type_index)
            .and_then(|table| table.assets_component_id)
            .ok_or(ReferenceError::Unregistered("the `Assets` of an asset"))?;
        Ok(Self {
            base: ReflectBase::Asset(handle, assets_id),
            place: Place::root(schema, type_index),
        })
    }

    /// What the value is rooted in.
    pub fn base(&self) -> &ReflectBase {
        &self.base
    }

    /// The path from the root to the value.
    pub fn place(&self) -> &Place {
        &self.place
    }

    /// Steps into the field `key`, see [`Place::field`].
    pub fn field(&mut self, schema: &Schema, key: MemberKey) -> Result<(), PlaceError> {
        self.place.field(schema, key)
    }

    /// Steps into the element `key`, see [`Place::element`].
    pub fn element(&mut self, schema: &Schema, key: ElementKey) -> Result<(), PlaceError> {
        self.place.element(schema, key)
    }
}
