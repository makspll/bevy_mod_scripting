//! # Motivation
//!
//! Traits and structs needed to support the creation of bindings for scripting languages.
//! reflection gives us access to `dyn PartialReflect` objects via their type name,
//! Scripting languages only really support `Clone` objects so if we want to support references,
//! we need wrapper types which have owned and ref variants.
use crate::{
    DynamicComponent, ReferencePart, ReferencePath, ReflectAllocationId, ScriptValue,
    WorldExtensions,
    error::InteropError,
    reflection_extensions::PartialReflectExt,
    schema::{Resolved, Schema, ScriptStruct},
};
use bevy_asset::{ReflectAsset, UntypedHandle};
use bevy_ecs::{component::Component, ptr::Ptr, resource::Resource};
use bevy_mod_scripting_derive::DebugWithTypeInfo;
use bevy_mod_scripting_display::{
    DebugWithTypeInfo, DisplayWithTypeInfo, OrFakeId, PrintReflectAsDebug, WithTypeInfo,
};
use bevy_mod_scripting_world::{WorldAccessGuard, WorldAccessRange, WorldGuard};
use bevy_reflect::{Access, OffsetAccess, ReflectRef, TypeRegistry};
use std::{any::TypeId, fmt::Debug};
use std::{ptr::NonNull, sync::Arc};
use {
    bevy_ecs::{
        change_detection::MutUntyped, component::ComponentId, entity::Entity,
        world::unsafe_world_cell::UnsafeWorldCell,
    },
    bevy_reflect::{ParsedPath, PartialReflect, Reflect, ReflectFromPtr, prelude::ReflectDefault},
};

/// A reference to an arbitrary reflected instance.
///
/// The reference can point to either the ECS, or to a value allocated for scripts which it keeps alive.
///
/// References are composed of two parts:
/// - The base kind, which specifies where the reference points to
/// - The path, which specifies how to access the value from the base.
///
/// Bindings defined on this type, apply to ALL references.
#[derive(Clone, PartialEq, Reflect, DebugWithTypeInfo)]
#[reflect(Default, opaque)]
#[debug_with_type_info(bms_display_path = "bevy_mod_scripting_display")]
#[non_exhaustive]
pub struct ReflectReference {
    /// The base type and id of the value we want to access
    pub base: ReflectBaseType,
    // TODO: experiment with Fixed capacity vec, boxed array etc, compromise between heap allocation and runtime cost
    // needs benchmarks first though
    /// The path from the top level type to the actual value we want to access
    pub reflect_path: ReferencePath,
}

impl DisplayWithTypeInfo for ReflectReference {
    fn display_with_type_info(
        &self,
        f: &mut std::fmt::Formatter<'_>,
        type_info_provider: Option<&WorldAccessGuard>,
    ) -> std::fmt::Result {
        // try to display the most information we can, the type info provider happens to be the world guard, we can
        // actually display the reference
        if let Some(guard) = type_info_provider {
            // Safety: should be safe as the guard is invalidated when world is released per iteration

            if let Ok(r) = self.with_reflect(guard.clone(), |s| {
                PrintReflectAsDebug::new_with_opt_info(s, Some(guard))
                    .to_string_with_type_info(f, Some(guard))
            }) {
                return r;
            }
        }

        f.write_str("(cannot access value, showing reference) ")?;
        self.base.display_with_type_info(f, type_info_provider)?;
        if !self.reflect_path.is_empty() {
            f.write_str(" at path ")?;
            self.reflect_path
                .display_with_type_info(f, type_info_provider)?;
        }

        Ok(())
    }
}

impl Default for ReflectReference {
    fn default() -> Self {
        Self {
            base: ReflectBaseType {
                type_id: None::<TypeId>.or_fake_id(),
                base_id: ReflectBase::Owned(ReflectAllocationId::new(())),
            },
            reflect_path: Default::default(),
        }
    }
}

#[profiling::all_functions]

impl ReflectReference {
    /// If this points to a variant of an enum, returns the name of the variant.
    pub fn variant_name(&self, world: WorldGuard) -> Result<Option<String>, InteropError> {
        self.with_reflect(world, |s| {
            s.reflect_ref()
                .as_enum()
                .ok()
                .map(|enum_ref| enum_ref.variant_name().to_owned())
        })
    }

    /// Creates a new infinite iterator. This iterator will keep returning the next element reference forever.
    pub fn into_iter_infinite(self) -> ReflectRefIter {
        ReflectRefIter::new_indexed(self)
    }

    /// If this is a reference to something with a length accessible via reflection, returns that length.
    pub fn len(&self, world: WorldGuard) -> Result<Option<usize>, InteropError> {
        if let Some(len) = self.script_struct_len(world.clone())? {
            return Ok(Some(len));
        }
        self.with_reflect(world, |r| match r.reflect_ref() {
            ReflectRef::Struct(s) => Some(s.field_len()),
            ReflectRef::TupleStruct(ts) => Some(ts.field_len()),
            ReflectRef::Tuple(t) => Some(t.field_len()),
            ReflectRef::List(l) => Some(l.len()),
            ReflectRef::Array(a) => Some(a.len()),
            ReflectRef::Map(m) => Some(m.len()),
            ReflectRef::Set(s) => Some(s.len()),
            ReflectRef::Enum(e) => Some(e.field_len()),
            _ => None,
        })
    }

    /// Create a new reference to a value by allocating it, the value lives as long as references to it.
    pub fn new_allocated<T: Reflect>(value: T) -> ReflectReference {
        let type_id = std::any::TypeId::of::<T>();
        let id = ReflectAllocationId::new(value);
        ReflectReference {
            base: ReflectBaseType {
                type_id,
                base_id: ReflectBase::Owned(id),
            },
            reflect_path: Default::default(),
        }
    }

    /// Creates a raw reference to an existing allocation without checking the type ID.
    /// If the type id does not match you will get runtime errors
    pub fn new_allocated_raw(type_id: TypeId, id: ReflectAllocationId) -> ReflectReference {
        ReflectReference {
            base: ReflectBaseType {
                type_id,
                base_id: ReflectBase::Owned(id),
            },
            reflect_path: Default::default(),
        }
    }

    /// Create a new reference to a value by allocating it.
    ///
    /// Prefer using [`Self::new_allocated`] if you have a value that implements [`Reflect`].
    /// Will fail if the value does not have represented type info with a specific type id.
    pub fn new_allocated_boxed_partial_reflect(
        value: Box<dyn PartialReflect>,
    ) -> Result<ReflectReference, InteropError> {
        Ok(ReflectReference {
            base: ReflectBaseType::new_allocated_base_partial(value)?,
            reflect_path: Default::default(),
        })
    }

    /// Create a new reference to a value by allocating it.
    pub fn new_allocated_boxed(value: Box<dyn Reflect>) -> ReflectReference {
        ReflectReference {
            base: ReflectBaseType::new_allocated_base(value),
            reflect_path: Default::default(),
        }
    }

    /// Create a new reference to resource
    pub fn new_resource_ref<T: Resource>(world: WorldGuard) -> Result<Self, InteropError> {
        Ok(Self {
            base: ReflectBaseType::new_resource_base::<T>(world)?,
            reflect_path: Default::default(),
        })
    }

    /// Create a new reference to component
    pub fn new_component_ref<T: Component>(
        entity: Entity,
        world: WorldGuard,
    ) -> Result<Self, InteropError> {
        Ok(Self {
            base: ReflectBaseType::new_component_base::<T>(entity, world)?,
            reflect_path: Default::default(),
        })
    }

    /// Create a new reference to component by id.
    ///
    /// # Safety
    /// - `type_id` must be the type of the component with `component_id`, accessing the value casts it to that type
    pub unsafe fn new_component_ref_by_id(
        entity: Entity,
        component_id: ComponentId,
        type_id: TypeId,
    ) -> Self {
        Self {
            base: ReflectBaseType {
                type_id,
                base_id: ReflectBase::Component(entity, component_id),
            },
            reflect_path: Default::default(),
        }
    }

    /// Create a new reference to resource by id.
    ///
    /// # Safety
    /// - `type_id` must be the type of the resource with `component_id`, accessing the value casts it to that type
    pub unsafe fn new_resource_ref_by_id(component_id: ComponentId, type_id: TypeId) -> Self {
        Self {
            base: ReflectBaseType {
                type_id,
                base_id: ReflectBase::Resource(component_id),
            },
            reflect_path: Default::default(),
        }
    }

    /// Create a new reference to an asset by untyped handle.
    /// If the type id is incorrect, you will get runtime errors when trying to access the value.
    pub fn new_asset_ref(
        handle: UntypedHandle,
        asset_type_id: TypeId,
        world: WorldGuard,
    ) -> Result<Self, InteropError> {
        Ok(Self {
            base: ReflectBaseType::new_asset_base(handle, asset_type_id, world)?,
            reflect_path: Default::default(),
        })
    }

    /// Tries get an untyped asset handle from this reference.
    pub fn try_untyped_asset_handle(
        &self,
        world: WorldGuard,
    ) -> Result<UntypedHandle, InteropError> {
        let handle_type_id = self.tail_type_id(world.clone())?.ok_or_else(|| {
            InteropError::invariant("Cannot determine handle type ID from reflection")
                .with_context("Asset handle reflection failed - handle may be invalid or corrupted")
        })?;

        let type_registry = world.type_registry();
        let type_registry = type_registry.read();
        let reflect_handle = type_registry
            .get_type_data::<bevy_asset::ReflectHandle>(handle_type_id)
            .ok_or_else(|| {
                InteropError::missing_type_data(
                    handle_type_id,
                    stringify!(ReflectHandle).into(),
                )
                .with_context("Handle type is not registered for asset operations - ensure that you registered it with bevy::App::register_asset_reflect::<T>()")
            })?;

        let untyped_handle = self.with_reflect(world.clone(), |reflect| {
            let reflect_any = reflect.try_as_reflect().ok_or_else(|| {
                InteropError::unsupported_operation(
                    Some(handle_type_id),
                    None,
                    "Asset handle must implement Reflect trait for asset operations",
                )
            })?;

            reflect_handle
                .downcast_handle_untyped(reflect_any.as_any())
                .ok_or_else(|| {
                    InteropError::could_not_downcast(self.clone(), handle_type_id).with_context(
                        "UntypedHandle downcast failed - handle may be of wrong type or corrupted",
                    )
                })
        })??;
        Ok(untyped_handle)
    }

    /// Get asset from world and return a mutable reference to it
    unsafe fn load_asset_mut<'w>(
        &self,
        handle: &UntypedHandle,
        world: WorldGuard<'w>,
    ) -> Result<&'w mut dyn Reflect, InteropError> {
        let type_registry = world.type_registry();
        let type_registry = type_registry.read();

        let reflect_asset: &ReflectAsset = type_registry
            .get_type_data(self.base.type_id)
            .ok_or_else(|| InteropError::unregistered_base(self.base.clone()))?;

        let world_cell = world.as_unsafe_world_cell()?;
        // Safety: The caller guarantees exclusive access to the asset through the WorldGuard,
        // and we've validated that the type_id matches the ReflectAsset type data.
        // The UnsafeWorldCell is valid for the lifetime 'w of the WorldGuard.
        let asset =
            unsafe { reflect_asset.get_unchecked_mut(world_cell, handle) }.ok_or_else(|| {
                InteropError::unsupported_operation(
                    Some(self.base.type_id),
                    None,
                    "Asset not loaded or handle is invalid",
                )
            })?;

        Ok(asset)
    }

    /// Indexes into the reflect path inside this reference.
    /// You can use [`Self::reflect`] and [`Self::reflect_mut`] to get the actual value.
    pub fn extend_path(&mut self, index: impl Iterator<Item = ReferencePart>) {
        self.reflect_path.extend(index);
    }

    /// Indexes into the reflect path inside this reference.
    /// You can use [`Self::reflect`] and [`Self::reflect_mut`] to get the actual value.
    pub fn push_path(&mut self, index: ReferencePart) {
        self.reflect_path.push(index);
    }

    /// Tries to downcast to the specified type and cloning the value if successful.
    pub fn downcast<O: Clone + PartialReflect>(
        &self,
        world: WorldGuard,
    ) -> Result<O, InteropError> {
        self.with_reflect(world, |r| {
            r.try_downcast_ref::<O>()
                .cloned()
                .ok_or_else(|| InteropError::could_not_downcast(self.clone(), TypeId::of::<O>()))
        })?
    }

    /// Attempts to create a `Box<dyn PartialReflect>` from the reference. This is possible using a few strategies:
    /// - If the reference is to a world, a [`crate::world::WorldCallbackAccess`] is created and boxed
    /// - If the reference has a [`bevy_reflect::ReflectFromReflect`] type data associated with it, the value is cloned using that impl.
    /// - If all above fails, [`bevy_reflect::PartialReflect::clone_value`] is used to clone the value.
    ///
    pub fn to_owned_value(
        &self,
        world: WorldGuard,
    ) -> Result<Box<dyn PartialReflect>, InteropError> {
        self.with_reflect(world.clone(), |r| {
            <dyn PartialReflect>::from_reflect_or_clone(r, world.clone())
        })?
    }

    /// Same as [`Self::to_owned_value`], but first checks the reference points to a value of the given type.
    pub fn to_owned_value_of_type(
        &self,
        world: WorldGuard,
        expected: TypeId,
    ) -> Result<Box<dyn PartialReflect>, InteropError> {
        let actual = self.tail_type_id(world.clone())?;
        if actual != Some(expected) {
            return Err(InteropError::type_mismatch(expected, actual));
        }
        self.to_owned_value(world)
    }

    /// The way to access the value of the reference, that is the pointed-to value.
    /// This method is safe to use as it ensures no-one else has aliasing access to the value at the same time.
    #[track_caller]
    pub fn with_reflect<O, F: FnOnce(&dyn PartialReflect) -> O>(
        &self,
        world: WorldGuard,
        f: F,
    ) -> Result<O, InteropError> {
        world.with_read_access_and_then(&self.base.base_id, || {
            Ok(f(unsafe { self.reflect_unsafe(world.clone()) }?
                .ok_or_else(|| {
                    InteropError::reflection_path_error(
                        "Reference was out of bounds or value is missing".into(),
                        Some(self.clone()),
                    )
                })?))
        })
    }

    /// The way to access the value of the reference, that is the pointed-to value.
    /// This method is safe to use as it ensures no-one else has aliasing access to the value at the same time.
    #[track_caller]
    pub fn with_reflect_mut<O, F: FnOnce(&mut dyn PartialReflect) -> O>(
        &self,
        world: WorldGuard,
        f: F,
    ) -> Result<O, InteropError> {
        world.with_write_access_and_then(&self.base.base_id, || {
            Ok(f(unsafe { self.reflect_mut_unsafe(world.clone()) }?
                .ok_or_else(|| {
                    InteropError::reflection_path_error(
                        "Reference was out of bounds or value is missing".into(),
                        Some(self.clone()),
                    )
                })?))
        })
    }

    /// Retrieves the type id of the value the reference points to.
    pub fn tail_type_id(&self, world: WorldGuard) -> Result<Option<TypeId>, InteropError> {
        if self.reflect_path.is_empty() {
            return Ok(Some(self.base.type_id));
        }
        self.with_reflect(world, |r| {
            r.get_represented_type_info().map(|t| t.type_id())
        })
    }

    /// Retrieves the type id of the elements in the value the reference points to.
    pub fn element_type_id(&self, world: WorldGuard) -> Result<Option<TypeId>, InteropError> {
        self.with_reflect(world, |r| r.element_type_id())
    }

    /// Retrieves the type id of the keys in the value the reference points to.
    pub fn key_type_id(&self, world: WorldGuard) -> Result<Option<TypeId>, InteropError> {
        self.with_reflect(world, |r| r.key_type_id())
    }

    /// Equivalent to [`Self::reflect_unsafe`] but expecting a non-None value from the reference, i.e. will return an Err if the reference is to a missing key in a dictionary.
    /// # Safety
    /// - The bounds of [`Self::reflect_unsafe`] must be upheld
    pub unsafe fn reflect_unsafe_non_empty<'w>(
        &self,
        world: WorldGuard<'w>,
    ) -> Result<&'w dyn PartialReflect, InteropError> {
        let val = unsafe { self.reflect_unsafe(world) }?;
        val.ok_or_else(|| {
            InteropError::reflection_path_error(
                "Reference out of bounds or value missing".into(),
                Some(self.clone()),
            )
        })
    }

    /// Retrieves a reference to the underlying `dyn PartialReflect` type valid for the 'w lifetime of the world cell
    /// # Safety
    ///
    /// - The caller must ensure the cell has permission to access the underlying value
    /// - The caller must ensure no aliasing references to the same value exist at all at the same time
    ///
    /// To do this safely you need to use [`crate::world::WorldAccessGuard::claim_read_access`] or [`crate::world::WorldAccessGuard::claim_global_access`] to ensure nobody else is currently accessing the value.
    /// Values allocated for scripts need a claim on the value itself (not global access), which also keeps them alive until it's released.
    pub unsafe fn reflect_unsafe<'w>(
        &self,
        world: WorldGuard<'w>,
    ) -> Result<Option<&'w dyn PartialReflect>, InteropError> {
        if let ReflectBase::Owned(id) = &self.base.base_id {
            // Safety: the caller holds a read claim, which keeps the allocation alive
            let type_registry = world.type_registry();
            let type_registry = type_registry.read();

            return self.walk_path(unsafe { &*id.get_ptr() }, &type_registry);
        }

        if let ReflectBase::Asset(handle, _) = &self.base.base_id {
            let type_registry = world.type_registry();
            let type_registry = type_registry.read();
            let reflect_asset: &ReflectAsset = type_registry
                .get_type_data(self.base.type_id)
                .ok_or_else(|| InteropError::unregistered_base(self.base.clone()))?;
            // Safety: asset bases are claimed as global access, so the caller may read the whole world
            let world_ref = unsafe { world.as_unsafe_world_cell()?.world() };
            let asset = reflect_asset.get(world_ref, handle).ok_or_else(|| {
                InteropError::unsupported_operation(
                    Some(self.base.type_id),
                    None,
                    "Asset not loaded or handle is invalid",
                )
            })?;
            return self.walk_path(asset.as_partial_reflect(), &type_registry);
        }

        let type_registry = world.type_registry();
        let type_registry = type_registry.read();

        // Safety: as this function
        if let Some((schema, base)) = unsafe { self.schema_base(&world, false) }? {
            let size = schema.component.layout().size();
            // Safety: the component's bytes, readable as the caller promises
            let bytes = unsafe { std::slice::from_raw_parts(base, size) };
            let parts = self.reflect_path.parts();
            let Resolved::At {
                ty,
                offset,
                consumed,
            } = schema.component.resolve(bytes, parts)
            else {
                return Ok(None);
            };
            // Safety: the leaf is at `offset` in the component
            let Some(mut leaf) = (unsafe { ty.reflect_leaf(base.add(offset), &type_registry) })
            else {
                return Ok(Some(&ScriptStruct));
            };
            for part in &parts[consumed..] {
                leaf = match part.reflect_element(leaf, &type_registry) {
                    Ok(Some(next)) => next,
                    _ => return Ok(None),
                };
            }
            return Ok(Some(leaf));
        }

        // all Reflect types should have this derived
        let from_ptr_data: &ReflectFromPtr = type_registry
            .get_type_data(self.base.type_id)
            .ok_or_else(|| InteropError::unregistered_base(self.base.clone()))?;

        if let ReflectBase::Component(entity, component_id) = &self.base.base_id {
            world.check_archetype_access(*entity, *component_id, false)?;
        }

        let ptr = unsafe {
            self.base
                .base_id
                .clone()
                .into_ptr(world.as_unsafe_world_cell()?)
        }
        .ok_or_else(|| InteropError::unregistered_base(self.base.clone()))?;

        // (Ptr) Safety: `base.type_id` is the type stored at `base.base_id`, an invariant of `ReflectBaseType`
        self.base
            .debug_assert_type_matches(world.as_unsafe_world_cell()?);

        let base = unsafe { from_ptr_data.ptr_as_reflect(ptr) };
        self.walk_path(base.as_partial_reflect(), &type_registry)
    }

    /// Equivalent to [`Self::reflect_mut_unsafe`] but expecting a non-None value from the reference, i.e. will return an Err if the reference is to a missing key in a dictionary.
    /// # Safety
    /// - The bounds of [`Self::reflect_mut_unsafe`] must be upheld
    pub unsafe fn reflect_mut_unsafe_non_empty<'w>(
        &self,
        world: WorldGuard<'w>,
    ) -> Result<&'w mut dyn PartialReflect, InteropError> {
        let val = unsafe { self.reflect_mut_unsafe(world) }?;
        val.ok_or_else(|| {
            InteropError::reflection_path_error(
                "Reference out of bounds or value missing".into(),
                Some(self.clone()),
            )
        })
    }

    /// Retrieves mutable reference to the underlying `dyn PartialReflect` type valid for the 'w lifetime of the world cell
    /// # Safety
    /// - The caller must ensure the cell has permission to access the underlying value
    /// - The caller must ensure no other references to the same value exist at all at the same time (even if you have the correct access)
    ///
    /// To do this safely you need to use [`crate::world::WorldAccessGuard::claim_write_access`] or [`crate::world::WorldAccessGuard::claim_global_access`] to ensure nobody else is currently accessing the value.
    /// Values allocated for scripts need a claim on the value itself (not global access), which also keeps them alive until it's released.
    pub unsafe fn reflect_mut_unsafe<'w>(
        &self,
        world: WorldGuard<'w>,
    ) -> Result<Option<&'w mut dyn PartialReflect>, InteropError> {
        if let ReflectBase::Owned(id) = &self.base.base_id {
            // Safety: the caller holds a write claim, which keeps the allocation alive
            let type_registry = world.type_registry();
            let type_registry = type_registry.read();
            return self.walk_path_mut(unsafe { &mut *id.get_ptr() }, &type_registry);
        };

        if let ReflectBase::Asset(handle, _) = &self.base.base_id {
            let asset = unsafe { self.load_asset_mut(handle, world.clone())? };
            let type_registry = world.type_registry();
            let type_registry = type_registry.read();
            return self.walk_path_mut(asset.as_partial_reflect_mut(), &type_registry);
        };

        let type_registry = world.type_registry();
        let type_registry = type_registry.read();

        // Safety: as this function
        if let Some((schema, base)) = unsafe { self.schema_base(&world, true) }? {
            let size = schema.component.layout().size();
            let parts = self.reflect_path.parts();
            // Safety: the component's bytes, writable as the caller promises, only read while the slice lives
            let bytes = unsafe { std::slice::from_raw_parts(base, size) };
            let Resolved::At {
                ty,
                offset,
                consumed,
            } = schema.component.resolve(bytes, parts)
            else {
                return Ok(None);
            };
            if ty.is_script_struct() {
                // Safety: a zero sized value
                return Ok(Some(unsafe {
                    &mut *NonNull::<ScriptStruct>::dangling().as_ptr()
                }));
            }
            // Safety: the leaf is at `offset` in the component, no other reference to it is alive
            let Some(mut leaf) = (unsafe { ty.reflect_leaf_mut(base.add(offset), &type_registry) })
            else {
                return Ok(None);
            };
            for part in &parts[consumed..] {
                leaf = match part.reflect_element_mut(leaf, &type_registry) {
                    Ok(Some(next)) => next,
                    _ => return Ok(None),
                };
            }
            return Ok(Some(leaf));
        }

        // all Reflect types should have this derived
        let from_ptr_data: &ReflectFromPtr = type_registry
            .get_type_data(self.base.type_id)
            .ok_or_else(|| InteropError::unregistered_base(self.base.clone()))?;

        if let ReflectBase::Component(entity, component_id) = &self.base.base_id {
            world.check_archetype_access(*entity, *component_id, true)?;
        }

        let ptr = unsafe {
            self.base
                .base_id
                .clone()
                .into_ptr_mut(world.as_unsafe_world_cell()?)
        }
        .ok_or_else(|| InteropError::unregistered_base(self.base.clone()))?;

        // (Ptr) Safety: `base.type_id` is the type stored at `base.base_id`, an invariant of `ReflectBaseType`
        self.base
            .debug_assert_type_matches(world.as_unsafe_world_cell()?);

        let base = unsafe { from_ptr_data.ptr_as_reflect_mut(ptr.into_inner()) };
        self.walk_path_mut(base.as_partial_reflect_mut(), &type_registry)
    }

    fn walk_path<'a>(
        &self,
        root: &'a dyn PartialReflect,
        type_registry: &TypeRegistry,
    ) -> Result<Option<&'a dyn PartialReflect>, InteropError> {
        self.reflect_path
            .reflect_element(root, type_registry)
            .map_err(|e| InteropError::reflection_path_error(e.to_string(), Some(self.clone())))
    }

    fn walk_path_mut<'a>(
        &self,
        root: &'a mut dyn PartialReflect,
        type_registry: &TypeRegistry,
    ) -> Result<Option<&'a mut dyn PartialReflect>, InteropError> {
        self.reflect_path
            .reflect_element_mut(root, type_registry)
            .map_err(|e| InteropError::reflection_path_error(e.to_string(), Some(self.clone())))
    }

    /// The schema and component address of a reference into a schema'd script component (see [`crate::schema`]),
    /// `None` for other references.
    ///
    /// # Safety
    /// As [`Self::reflect_unsafe`] (`write`: [`Self::reflect_mut_unsafe`]).
    unsafe fn schema_base(
        &self,
        world: &WorldGuard,
        write: bool,
    ) -> Result<Option<(Arc<Schema>, *mut u8)>, InteropError> {
        if self.base.type_id != TypeId::of::<ScriptStruct>() {
            return Ok(None);
        }
        let ReflectBase::Component(entity, component_id) = self.base.base_id else {
            return Err(InteropError::unregistered_base(self.base.clone()));
        };
        let schema = world
            .component_registry()
            .read()
            .schema(component_id)
            .cloned()
            .ok_or_else(|| InteropError::unregistered_base(self.base.clone()))?;
        world.check_archetype_access(entity, component_id, write)?;
        let cell = world.as_unsafe_world_cell()?;
        let base = self.base.base_id.clone();
        // Safety: promised by the caller
        let ptr = unsafe {
            match write {
                true => base.into_ptr_mut(cell).map(|ptr| ptr.into_inner().as_ptr()),
                false => base.into_ptr(cell).map(|ptr| ptr.as_ptr() as *mut u8),
            }
        }
        .ok_or_else(|| InteropError::unregistered_base(self.base.clone()))?;
        Ok(Some((schema, ptr)))
    }

    /// Whether this reference points into a schema'd script component, see [`crate::schema`].
    pub fn is_schema_reference(&self) -> bool {
        self.base.type_id == TypeId::of::<ScriptStruct>()
    }

    /// Reads the struct or array of a schema'd script component this reference points to, see [`crate::schema`].
    pub fn read_script_struct(&self, world: WorldGuard) -> Result<ScriptValue, InteropError> {
        world.with_read_access_and_then(&self.base.base_id, || {
            // Safety: read access is claimed
            let Some((schema, base)) = (unsafe { self.schema_base(&world, false) })? else {
                return Err(InteropError::str(
                    "not a reference into a schema'd component",
                ));
            };
            // Safety: the component's bytes, read access is claimed
            let bytes =
                unsafe { std::slice::from_raw_parts(base, schema.component.layout().size()) };
            let parts = self.reflect_path.parts();
            match schema.component.resolve(bytes, parts) {
                Resolved::At {
                    ty,
                    offset,
                    consumed,
                } if consumed == parts.len() && ty.is_script_struct() => {
                    Ok(ty.read(&bytes[offset..]))
                }
                _ => Err(InteropError::reflection_path_error(
                    "not a struct or array of a schema'd component".into(),
                    Some(self.clone()),
                )),
            }
        })
    }

    /// Writes `value` to the struct or array of a schema'd script component this reference points to, or appends it if
    /// the reference is one past an array's end (see [`crate::schema::SchemaType::write`]). Gives the value back for
    /// anything else, which is written by reflection.
    pub fn write_script_struct(
        &self,
        world: WorldGuard,
        value: ScriptValue,
    ) -> Result<Option<ScriptValue>, InteropError> {
        if !self.is_schema_reference() {
            return Ok(Some(value));
        }
        // a struct or array of a schema'd component is read before this one is claimed: it may be the same
        let value = match value {
            ScriptValue::Reference(reference) if reference.is_schema_reference() => {
                match reference.read_script_struct(world.clone()) {
                    Ok(value) => value,
                    Err(_) => ScriptValue::Reference(reference),
                }
            }
            value => value,
        };
        world.with_write_access_and_then(&self.base.base_id, || {
            // Safety: write access is claimed
            let Some((schema, base)) = (unsafe { self.schema_base(&world, true) })? else {
                return Ok(Some(value));
            };
            // Safety: the component's bytes, write access is claimed
            let bytes =
                unsafe { std::slice::from_raw_parts_mut(base, schema.component.layout().size()) };
            let parts = self.reflect_path.parts();
            // written to a copy first, so a failed write changes nothing
            let (target, offset, push) = match schema.component.resolve(bytes, parts) {
                Resolved::At {
                    ty,
                    offset,
                    consumed,
                } if consumed == parts.len() && ty.is_script_struct() => (ty, offset, false),
                Resolved::End { array, offset } => (array, offset, true),
                _ => return Ok(Some(value)),
            };
            let place = &mut bytes[offset..offset + target.layout().size()];
            let mut written = place.to_vec();
            match push {
                true => target.push(&mut written, value, &world)?,
                false => target.write(&mut written, value, &world)?,
            }
            place.copy_from_slice(&written);
            Ok(None)
        })
    }

    /// The number of items of the array of a schema'd script component this reference points to, `None` for anything
    /// else.
    pub fn script_struct_len(&self, world: WorldGuard) -> Result<Option<usize>, InteropError> {
        if !self.is_schema_reference() {
            return Ok(None);
        }
        world.with_read_access_and_then(&self.base.base_id, || {
            // Safety: read access is claimed
            let Some((schema, base)) = (unsafe { self.schema_base(&world, false) })? else {
                return Ok(None);
            };
            // Safety: the component's bytes, read access is claimed
            let bytes =
                unsafe { std::slice::from_raw_parts(base, schema.component.layout().size()) };
            let parts = self.reflect_path.parts();
            Ok(match schema.component.resolve(bytes, parts) {
                Resolved::At {
                    ty,
                    offset,
                    consumed,
                } if consumed == parts.len() => ty.array_len(&bytes[offset..]),
                _ => None,
            })
        })
    }
}

/// The type id and base id of the value we want to access
#[derive(Clone, PartialEq, Eq, PartialOrd, DebugWithTypeInfo)]
#[debug_with_type_info(bms_display_path = "bevy_mod_scripting_display")]
pub struct ReflectBaseType {
    /// The type id of the value we want to access
    /// This MUST always be inline with the type id we are pointing to
    pub(crate) type_id: TypeId,
    /// The base kind of the value we want to access, private as it must match `type_id`
    pub(crate) base_id: ReflectBase,
}

impl DisplayWithTypeInfo for ReflectBaseType {
    fn display_with_type_info(
        &self,
        f: &mut std::fmt::Formatter<'_>,
        type_info_provider: Option<&WorldGuard>,
    ) -> std::fmt::Result {
        f.write_str("base type: ")?;
        WithTypeInfo::new_with_opt_info(&self.type_id, type_info_provider)
            .display_with_type_info(f, type_info_provider)?;
        f.write_str(", of kind: ")?;
        self.base_id.display_with_type_info(f, type_info_provider)?;
        Ok(())
    }
}

impl ReflectBaseType {
    #[inline]
    /// Returns the type id of the value pointed to by the base
    pub fn type_id(&self) -> TypeId {
        self.type_id
    }

    #[inline]
    /// Returns where the value pointed to by the base lives
    pub fn base_id(&self) -> &ReflectBase {
        &self.base_id
    }

    /// Debug check of the invariant that `type_id` is the type stored at `base_id`
    #[inline]
    fn debug_assert_type_matches(&self, world: UnsafeWorldCell) {
        if let ReflectBase::Component(_, id) | ReflectBase::Resource(id) = &self.base_id {
            debug_assert_eq!(
                world
                    .components()
                    .get_info(*id)
                    // components registered by scripts have no type, they are stored as `DynamicComponent`s
                    .map(|i| i.type_id().unwrap_or(TypeId::of::<DynamicComponent>())),
                Some(self.type_id),
                "reference type id doesn't match the component or resource it points to"
            );
        }
    }

    /// Create a new reflection base pointing to a component on the given entity
    pub fn new_component_base<T: Component>(
        entity: Entity,
        world: WorldGuard,
    ) -> Result<Self, InteropError> {
        let type_id = TypeId::of::<T>();

        Ok(Self {
            type_id,
            base_id: ReflectBase::Component(
                entity,
                world.get_component_id(type_id)?.ok_or_else(|| {
                    InteropError::unregistered_component_or_resource_type(type_id)
                })?,
            ),
        })
    }

    /// Create a new reflection base pointing to a resource
    pub fn new_resource_base<T: Resource>(world: WorldGuard) -> Result<Self, InteropError> {
        let type_id = TypeId::of::<T>();
        Ok(Self {
            type_id,
            base_id: ReflectBase::Resource(
                world.get_resource_id(type_id)?.ok_or_else(|| {
                    InteropError::unregistered_component_or_resource_type(type_id)
                })?,
            ),
        })
    }

    /// Create a new reflection base pointing to a newly allocated value
    pub fn new_allocated_base(value: Box<dyn Reflect>) -> Self {
        let type_id = (*value).type_id();
        let id = ReflectAllocationId::new_boxed(value.into_partial_reflect());
        Self {
            type_id,
            base_id: ReflectBase::Owned(id),
        }
    }

    /// Create a new reflection base pointing to a newly allocated value
    pub fn new_allocated_base_partial(
        value: Box<dyn PartialReflect>,
    ) -> Result<Self, InteropError> {
        match value.get_represented_type_info() {
            Some(i) => {
                let id = ReflectAllocationId::new_boxed(value);
                Ok(Self {
                    type_id: i.type_id(),
                    base_id: ReflectBase::Owned(id),
                })
            }
            None => Err(InteropError::unsupported_operation(
                None,
                Some(value),
                "Tried to create a reference base to a partial reflect value with no represented type info",
            )),
        }
    }

    /// Create a new reflection base pointing to an asset with untyped handle
    pub fn new_asset_base(
        handle: UntypedHandle,
        asset_type_id: TypeId,
        world: WorldGuard,
    ) -> Result<Self, InteropError> {
        // We need to get the Assets<T> resource ComponentId by type registry lookup
        let type_registry = world.type_registry();
        let type_registry = type_registry.read();

        // Get the ReflectAsset data to find the Assets<T> resource type ID
        let reflect_asset: &ReflectAsset =
            type_registry.get_type_data(asset_type_id).ok_or_else(|| {
                InteropError::unsupported_operation(
                    Some(asset_type_id),
                    None,
                    "Asset type is not registered with ReflectAsset type data",
                )
            })?;

        let assets_resource_type_id = reflect_asset.assets_resource_type_id();

        // Convert the TypeId to ComponentId via unsafe world cell
        let world_cell = world.as_unsafe_world_cell()?;
        let components = world_cell.components();
        let assets_resource_id = components.get_id(assets_resource_type_id).ok_or_else(|| {
            InteropError::unsupported_operation(
                Some(assets_resource_type_id),
                None,
                "Assets<T> resource is not registered in the world",
            )
        })?;

        Ok(Self {
            type_id: asset_type_id,
            base_id: ReflectBase::Asset(handle, assets_resource_id),
        })
    }
}

/// The Id of the kind of reflection base being pointed to
#[derive(Clone, PartialEq, Eq, PartialOrd, DebugWithTypeInfo)]
#[debug_with_type_info(bms_display_path = "bevy_mod_scripting_display")]
pub enum ReflectBase {
    /// A component of an entity
    Component(Entity, ComponentId),
    /// A resource
    Resource(ComponentId),
    /// An allocation
    Owned(ReflectAllocationId),
    /// An asset accessed by handle, and the id of its `Assets<T>` resource.
    ///
    /// Claims on assets are global, so they can't be accessed in non-exclusive script systems.
    Asset(UntypedHandle, ComponentId),
}

impl From<&ReflectBase> for WorldAccessRange {
    fn from(val: &ReflectBase) -> Self {
        match val {
            ReflectBase::Component(_, component_id) | ReflectBase::Resource(component_id) => {
                WorldAccessRange::ComponentOrResource(*component_id)
            }
            // reading an asset needs `&World` (`ReflectAsset::get`), and writing it `&mut Assets<T>`
            ReflectBase::Asset(..) => WorldAccessRange::Global,
            ReflectBase::Owned(reflect_allocation_id) => reflect_allocation_id.into(),
        }
    }
}

impl DisplayWithTypeInfo for ReflectBase {
    fn display_with_type_info(
        &self,
        f: &mut std::fmt::Formatter<'_>,
        type_info_provider: Option<&WorldGuard>,
    ) -> std::fmt::Result {
        match self {
            ReflectBase::Component(entity, component_id) => {
                f.write_str("component: ")?;
                WithTypeInfo::new_with_opt_info(component_id, type_info_provider)
                    .display_with_type_info(f, type_info_provider)?;
                f.write_str(", on entity: ")?;
                entity.fmt(f)
            }
            ReflectBase::Resource(component_id) => {
                f.write_str("resource: ")?;
                WithTypeInfo::new_with_opt_info(component_id, type_info_provider)
                    .display_with_type_info(f, type_info_provider)
            }
            ReflectBase::Owned(id) => {
                if let Some(guard) = type_info_provider
                    && let Ok(v) = guard.with_read_access(id, || {
                        // Safety: we have read access, and `id` keeps the value alive
                        PrintReflectAsDebug::new_with_opt_info(
                            unsafe { &*id.get_ptr() },
                            Some(guard),
                        )
                        .to_string_with_type_info(f, Some(guard))
                    })
                {
                    return v;
                }

                f.write_str("allocated value with id: ")?;
                WithTypeInfo::new_with_opt_info(id, type_info_provider)
                    .display_with_type_info(f, type_info_provider)
            }
            ReflectBase::Asset(handle, assets_resource_id) => {
                f.write_str("asset with handle: ")?;
                write!(f, "{handle:?}")?;
                f.write_str(", in Assets resource: ")?;
                WithTypeInfo::new_with_opt_info(assets_resource_id, type_info_provider)
                    .display_with_type_info(f, type_info_provider)
            }
        }
    }
}

#[profiling::all_functions]
impl ReflectBase {
    /// Retrieves the pointer to the underlying `dyn PartialReflect` object valid for the 'w lifteime of the world cell
    ///
    /// # Safety
    /// - The caller must ensure the cell has permission to access the underlying value
    /// - The caller must ensure no aliasing mutable references to the same value exist at the same time
    pub unsafe fn into_ptr(self, world: UnsafeWorldCell<'_>) -> Option<Ptr<'_>> {
        match self {
            ReflectBase::Component(entity, component_id) => {
                // Safety: the caller ensures invariants hold
                unsafe { world.get_entity(entity).ok()?.get_by_id(component_id) }
            }
            ReflectBase::Resource(component_id) => {
                // Safety: the caller ensures invariants hold
                unsafe { world.get_resource_by_id(component_id) }
            }
            _ => None,
        }
    }

    /// Retrieves the pointer to the underlying `dyn PartialReflect` object valid for the 'w lifteime of the world cell
    ///
    /// # Safety
    /// - The caller must ensure the cell has permission to access the underlying value
    /// - The caller must ensure no aliasing references to the same value exist at all at the same time
    pub unsafe fn into_ptr_mut(self, world: UnsafeWorldCell<'_>) -> Option<MutUntyped<'_>> {
        match self {
            ReflectBase::Component(entity, component_id) => {
                // Safety: the caller ensures invariants hold
                unsafe { world.get_entity(entity).ok()?.get_mut_by_id(component_id) }.ok()
            }
            ReflectBase::Resource(component_id) => {
                // Safety: the caller ensures invariants hold
                unsafe { world.get_resource_mut_by_id(component_id) }
            }
            _ => None,
        }
    }
}

/// An iterator over a reflect reference that will keep returning the next element forever.
pub trait ReflectionPathExt {
    /// Assumes the accesses are 1 indexed and converts them to 0 indexed
    fn convert_to_0_indexed(&mut self);
    /// Returns true if the path is empty
    fn is_empty(&self) -> bool;
    /// Returns an iterator over the accesses
    fn iter(&self) -> impl Iterator<Item = &OffsetAccess>;
}
#[profiling::all_functions]
impl ReflectionPathExt for ParsedPath {
    /// Assumes the accesses are 1 indexed and converts them to 0 indexed
    fn convert_to_0_indexed(&mut self) {
        self.0.iter_mut().for_each(|a| match a.access {
            Access::FieldIndex(ref mut i) => *i -= 1,
            Access::TupleIndex(ref mut i) => *i -= 1,
            Access::ListIndex(ref mut i) => *i -= 1,
            _ => {}
        });
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn iter(&self) -> impl Iterator<Item = &OffsetAccess> {
        self.0.iter()
    }
}

/// A generic iterator over any reflected value.
/// Unlike a normal iterator, this one does not have a halting condition, it will keep returning elements forever.
/// The iterator does not try to access the value, it just works out the next index/key to access.
/// You will know you've reached the end when you get an error when trying to access the next element.
#[derive(Clone, DebugWithTypeInfo)]
#[debug_with_type_info(bms_display_path = "bevy_mod_scripting_display")]
pub struct ReflectRefIter {
    pub(crate) base: ReflectReference,
    // TODO: support maps etc
    pub(crate) index: IterationKey,
}

#[derive(Clone, PartialEq, Eq, DebugWithTypeInfo)]
#[debug_with_type_info(bms_display_path = "bevy_mod_scripting_display")]
/// The key of the current iteration
pub enum IterationKey {
    /// The current index
    Index(usize),
}

#[profiling::all_functions]
impl ReflectRefIter {
    /// Creates a new iterator that will keep returning the next element forever.
    pub fn new_indexed(base: ReflectReference) -> Self {
        Self {
            base,
            index: IterationKey::Index(0),
        }
    }

    /// Returns the current index of the iterator
    pub fn index(&self) -> IterationKey {
        self.index.clone()
    }

    /// Returns the next element in the iterator, it does not have a halting condition
    pub fn next_ref(&mut self) -> (ReflectReference, IterationKey) {
        let index = self.index();
        let next = match &mut self.index {
            IterationKey::Index(i) => {
                let mut next = self.base.clone();
                let parsed_path = ReferencePart::IntegerAccess(*i as i64);
                next.push_path(parsed_path);
                *i += 1;
                next
            }
        };
        (next, index)
    }
}

#[profiling::all_functions]
impl Iterator for ReflectRefIter {
    type Item = Result<ReflectReference, InteropError>;

    fn next(&mut self) -> Option<Self::Item> {
        Some(Ok(self.next_ref().0))
    }
}

#[cfg(test)]
mod test {
    use bevy_ecs::{
        component::Component, reflect::AppTypeRegistry, resource::Resource, world::World,
    };

    use crate::{
        CurrentScriptAttachment, WorldExtensions,
        function::script_function::AppScriptFunctionRegistry,
    };

    use super::*;

    #[derive(Reflect, Component, Debug, Clone, PartialEq)]
    struct TestComponent(Vec<String>);

    #[derive(Reflect, Resource, Debug, Clone, PartialEq)]
    struct TestResource(Vec<String>);

    fn setup_world() -> World {
        let mut world = World::default();

        let type_registry = AppTypeRegistry::default();
        {
            let mut guard_type_registry = type_registry.write();
            guard_type_registry.register::<TestComponent>();
            guard_type_registry.register::<TestResource>();
        }

        world.insert_resource(type_registry);

        let script_function_registry = AppScriptFunctionRegistry::default();
        world.insert_resource(script_function_registry);

        world
    }

    #[test]
    fn test_component_ref() {
        let mut world = setup_world();
        let cache = WorldAccessGuard::setup_cache(&world, CurrentScriptAttachment::empty());

        let entity = world
            .spawn(TestComponent(vec!["hello".to_owned(), "world".to_owned()]))
            .id();

        let world_guard = WorldGuard::new_exclusive(&mut world, cache);

        let mut component_ref =
            ReflectReference::new_component_ref::<TestComponent>(entity, world_guard.clone())
                .expect("could not create component reference");

        // index into component
        assert_eq!(
            component_ref
                .tail_type_id(world_guard.clone())
                .unwrap()
                .unwrap(),
            TypeId::of::<TestComponent>()
        );

        component_ref
            .with_reflect(world_guard.clone(), |s| {
                let s = s.try_downcast_ref::<TestComponent>().unwrap();
                assert_eq!(
                    s,
                    &TestComponent(vec!["hello".to_owned(), "world".to_owned()])
                );
            })
            .unwrap();

        // index into vec field
        component_ref.push_path(ReferencePart::IntegerAccess(0));
        assert_eq!(
            component_ref
                .tail_type_id(world_guard.clone())
                .unwrap()
                .unwrap(),
            TypeId::of::<Vec<String>>()
        );

        assert_eq!(
            component_ref
                .element_type_id(world_guard.clone())
                .unwrap()
                .unwrap(),
            TypeId::of::<String>()
        );

        assert_eq!(
            component_ref
                .key_type_id(world_guard.clone())
                .unwrap()
                .unwrap(),
            TypeId::of::<usize>()
        );

        component_ref
            .with_reflect(world_guard.clone(), |s| {
                let s = s.try_downcast_ref::<Vec<String>>().unwrap();
                assert_eq!(s, &vec!["hello".to_owned(), "world".to_owned()]);
            })
            .unwrap();

        // index into vec
        component_ref.push_path(ReferencePart::IntegerAccess(0));

        component_ref
            .with_reflect(world_guard.clone(), |s| {
                let s = s.try_downcast_ref::<String>().unwrap();
                assert_eq!(s, "hello");
            })
            .unwrap();

        assert_eq!(
            component_ref
                .tail_type_id(world_guard.clone())
                .unwrap()
                .unwrap(),
            TypeId::of::<String>()
        );
    }

    #[test]
    fn test_resource_ref() {
        let mut world = setup_world();
        let cache = WorldAccessGuard::setup_cache(&world, CurrentScriptAttachment::empty());
        world.insert_resource(TestResource(vec!["hello".to_owned(), "world".to_owned()]));

        let world_guard = WorldGuard::new_exclusive(&mut world, cache);

        let mut resource_ref =
            ReflectReference::new_resource_ref::<TestResource>(world_guard.clone())
                .expect("could not create resource reference");

        // index into resource
        assert_eq!(
            resource_ref
                .tail_type_id(world_guard.clone())
                .unwrap()
                .unwrap(),
            TypeId::of::<TestResource>()
        );

        resource_ref
            .with_reflect(world_guard.clone(), |s| {
                let s = s.try_downcast_ref::<TestResource>().unwrap();
                assert_eq!(
                    s,
                    &TestResource(vec!["hello".to_owned(), "world".to_owned()])
                );
            })
            .unwrap();

        // index into vec field
        resource_ref.push_path(ReferencePart::IntegerAccess(0));

        assert_eq!(
            resource_ref
                .tail_type_id(world_guard.clone())
                .unwrap()
                .unwrap(),
            TypeId::of::<Vec<String>>()
        );

        assert_eq!(
            resource_ref
                .element_type_id(world_guard.clone())
                .unwrap()
                .unwrap(),
            TypeId::of::<String>()
        );

        assert_eq!(
            resource_ref
                .key_type_id(world_guard.clone())
                .unwrap()
                .unwrap(),
            TypeId::of::<usize>()
        );

        resource_ref
            .with_reflect(world_guard.clone(), |s| {
                let s = s.try_downcast_ref::<Vec<String>>().unwrap();
                assert_eq!(s, &vec!["hello".to_owned(), "world".to_owned()]);
            })
            .unwrap();

        // index into vec
        resource_ref.push_path(ReferencePart::IntegerAccess(0));

        resource_ref
            .with_reflect(world_guard.clone(), |s| {
                let s = s.try_downcast_ref::<String>().unwrap();
                assert_eq!(s, "hello");
            })
            .unwrap();

        assert_eq!(
            resource_ref
                .tail_type_id(world_guard.clone())
                .unwrap()
                .unwrap(),
            TypeId::of::<String>()
        );
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "reference type id doesn't match")]
    fn by_id_ref_with_wrong_type_is_caught_in_debug() {
        let mut world = setup_world();
        let cache = WorldAccessGuard::setup_cache(&world, CurrentScriptAttachment::empty());
        let entity = world.spawn(TestComponent(vec![])).id();
        let component_id = world.register_component::<TestComponent>();
        let world_guard = WorldGuard::new_exclusive(&mut world, cache);

        // breaks the safety contract on purpose, the debug check fires before the cast
        let reference = unsafe {
            ReflectReference::new_component_ref_by_id(
                entity,
                component_id,
                TypeId::of::<TestResource>(),
            )
        };
        let _ = reference.with_reflect(world_guard, |_| ());
    }

    #[test]
    fn test_allocation_ref() {
        let mut world = setup_world();
        let cache = WorldAccessGuard::setup_cache(&world, CurrentScriptAttachment::empty());

        let value: TestComponent = TestComponent(vec!["hello".to_owned(), "world".to_owned()]);

        let world_guard = WorldGuard::new_exclusive(&mut world, cache);
        let mut allocation_ref = ReflectReference::new_allocated(value);

        // index into component
        assert_eq!(
            allocation_ref
                .tail_type_id(world_guard.clone())
                .unwrap()
                .unwrap(),
            TypeId::of::<TestComponent>()
        );

        allocation_ref
            .with_reflect(world_guard.clone(), |s| {
                let s = s.try_downcast_ref::<TestComponent>().unwrap();
                assert_eq!(
                    s,
                    &TestComponent(vec!["hello".to_owned(), "world".to_owned()])
                );
            })
            .unwrap();

        // index into vec field
        allocation_ref.push_path(ReferencePart::IntegerAccess(0));
        assert_eq!(
            allocation_ref
                .tail_type_id(world_guard.clone())
                .unwrap()
                .unwrap(),
            TypeId::of::<Vec<String>>()
        );

        assert_eq!(
            allocation_ref
                .element_type_id(world_guard.clone())
                .unwrap()
                .unwrap(),
            TypeId::of::<String>()
        );

        assert_eq!(
            allocation_ref
                .key_type_id(world_guard.clone())
                .unwrap()
                .unwrap(),
            TypeId::of::<usize>()
        );

        allocation_ref
            .with_reflect(world_guard.clone(), |s| {
                let s = s.try_downcast_ref::<Vec<String>>().unwrap();
                assert_eq!(s, &vec!["hello".to_owned(), "world".to_owned()]);
            })
            .unwrap();

        // index into vec
        allocation_ref.push_path(ReferencePart::IntegerAccess(0));

        allocation_ref
            .with_reflect(world_guard.clone(), |s| {
                let s = s.try_downcast_ref::<String>().unwrap();
                assert_eq!(s, "hello");
            })
            .unwrap();

        assert_eq!(
            allocation_ref
                .tail_type_id(world_guard.clone())
                .unwrap()
                .unwrap(),
            TypeId::of::<String>()
        );

        // claims hold across guards, i.e. nested guards or script systems on other threads, each with its own access map
        let mut other_world = setup_world();
        let cache = WorldAccessGuard::setup_cache(&other_world, CurrentScriptAttachment::empty());
        let other_guard = WorldGuard::new_exclusive(&mut other_world, cache);
        let other_ref = allocation_ref.clone();
        allocation_ref
            .with_reflect_mut(world_guard.clone(), |_| {
                assert!(other_ref.with_reflect(other_guard.clone(), |_| ()).is_err());
            })
            .unwrap();
        allocation_ref
            .with_reflect(world_guard.clone(), |_| {
                assert!(other_ref.with_reflect(other_guard.clone(), |_| ()).is_ok());
                assert!(
                    other_ref
                        .with_reflect_mut(other_guard.clone(), |_| ())
                        .is_err()
                );
            })
            .unwrap();
        // and are released with the last claim of a map
        assert!(other_ref.with_reflect_mut(other_guard, |_| ()).is_ok());
    }

    #[test]
    fn test_asset_ref() {
        #[derive(bevy_asset::Asset, Reflect)]
        struct TestAsset(u32);

        let mut world = setup_world();
        {
            let registry = world.resource::<AppTypeRegistry>();
            let mut registry = registry.write();
            registry.register::<TestAsset>();
            registry.register_type_data::<TestAsset, ReflectAsset>();
        }
        let mut assets = bevy_asset::Assets::<TestAsset>::default();
        let handle = assets.add(TestAsset(1)).untyped();
        world.insert_resource(assets);
        let entity = world.spawn(TestComponent(vec![])).id();
        let changed_at = world
            .get_resource_change_ticks::<bevy_asset::Assets<TestAsset>>()
            .unwrap()
            .changed;
        world.increment_change_tick();

        let cache = WorldAccessGuard::setup_cache(&world, CurrentScriptAttachment::empty());
        let world_guard = WorldGuard::new_exclusive(&mut world, cache);
        let asset_ref =
            ReflectReference::new_asset_ref(handle, TypeId::of::<TestAsset>(), world_guard.clone())
                .unwrap();

        // nested reads, i.e. `asset == asset`, share the asset
        let equal = asset_ref
            .with_reflect(world_guard.clone(), |a| {
                asset_ref.with_reflect(world_guard.clone(), |b| {
                    a.reflect_partial_eq(b).unwrap_or(false)
                })
            })
            .unwrap()
            .unwrap();
        assert!(equal);

        // asset claims are global, they can't overlap a component write
        let component_ref =
            ReflectReference::new_component_ref::<TestComponent>(entity, world_guard.clone())
                .unwrap();
        assert!(
            component_ref
                .with_reflect_mut(world_guard.clone(), |_| {
                    asset_ref.with_reflect(world_guard.clone(), |_| ())
                })
                .unwrap()
                .is_err()
        );
        drop(world_guard);

        // reads don't mark the assets as changed
        let ticks = world
            .get_resource_change_ticks::<bevy_asset::Assets<TestAsset>>()
            .unwrap();
        assert_eq!(ticks.changed, changed_at);
    }
}
