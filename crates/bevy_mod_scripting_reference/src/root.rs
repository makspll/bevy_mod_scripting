//! What references are rooted in: a component, a resource, an asset or a value allocated for scripts.

use crate::{ReferenceError, ReflectAllocationId};
use bevy_asset::{ReflectAsset, UntypedHandle};
use bevy_ecs::{component::ComponentId, entity::Entity};
use bevy_mod_scripting_derive::DebugWithTypeInfo;
use bevy_mod_scripting_display::{
    DebugWithTypeInfo, DisplayWithTypeInfo, PrintReflectAsDebug, WithTypeInfo,
};
use bevy_mod_scripting_world::{WorldAccessRange, WorldGuard};
use bevy_ptr::{Ptr, PtrMut};
use std::ptr::NonNull;

/// The value a reference is rooted in. A [`bevy_mod_scripting_schema::Place`] goes on from it, and must start at its
/// type.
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

impl ReflectBase {
    /// A pointer to the root value, for reading.
    ///
    /// # Safety
    /// Read access to the root is claimed in `world` for `'w`.
    pub unsafe fn ptr<'w>(&self, world: &WorldGuard<'w>) -> Result<Ptr<'w>, ReferenceError> {
        let cell = world
            .as_unsafe_world_cell()
            .map_err(ReferenceError::world)?;
        match self {
            ReflectBase::Component(entity, component_id) => {
                world
                    .check_archetype_access(*entity, *component_id, false)
                    .map_err(ReferenceError::world)?;
                let entity = cell
                    .get_entity(*entity)
                    .map_err(|_| ReferenceError::Missing)?;
                // SAFETY: read access claimed by the caller
                unsafe { entity.get_by_id(*component_id) }
            }
            // SAFETY: as above
            ReflectBase::Resource(component_id) => unsafe {
                cell.get_resource_by_id(*component_id)
            },
            // SAFETY: the claim keeps the allocation alive and unwritten
            ReflectBase::Owned(id) => Some(unsafe { Ptr::new(Self::allocated(id)) }),
            ReflectBase::Asset(handle, _) => {
                let type_registry = world.type_registry();
                let type_registry = type_registry.read();
                let reflect_asset = type_registry
                    .get_type_data::<ReflectAsset>(handle.type_id())
                    .ok_or(ReferenceError::Missing)?;
                // SAFETY: asset claims are global, so nothing writes the world for 'w
                let asset = reflect_asset.get(unsafe { cell.world() }, handle);
                // the data pointer of the concrete asset
                asset.map(|asset| unsafe { Ptr::new(NonNull::from(asset).cast()) })
            }
        }
        .ok_or(ReferenceError::Missing)
    }

    /// A pointer to the root value, for writing. Components and resources are marked changed.
    ///
    /// # Safety
    /// Write access to the root is claimed in `world` for `'w`.
    pub unsafe fn ptr_mut<'w>(&self, world: &WorldGuard<'w>) -> Result<PtrMut<'w>, ReferenceError> {
        let cell = world
            .as_unsafe_world_cell()
            .map_err(ReferenceError::world)?;
        match self {
            ReflectBase::Component(entity, component_id) => {
                world
                    .check_archetype_access(*entity, *component_id, true)
                    .map_err(ReferenceError::world)?;
                let entity = cell
                    .get_entity(*entity)
                    .map_err(|_| ReferenceError::Missing)?;
                // SAFETY: write access claimed by the caller
                unsafe { entity.get_mut_by_id(*component_id) }
                    .ok()
                    .map(|value| value.into_inner())
            }
            // SAFETY: as above
            ReflectBase::Resource(component_id) => {
                unsafe { cell.get_resource_mut_by_id(*component_id) }
                    .map(|value| value.into_inner())
            }
            // SAFETY: the claim keeps the allocation alive and otherwise unaccessed
            ReflectBase::Owned(id) => Some(unsafe { PtrMut::new(Self::allocated(id)) }),
            ReflectBase::Asset(handle, _) => {
                let type_registry = world.type_registry();
                let type_registry = type_registry.read();
                let reflect_asset = type_registry
                    .get_type_data::<ReflectAsset>(handle.type_id())
                    .ok_or(ReferenceError::Missing)?;
                // SAFETY: asset claims are global, so nothing else accesses the world for 'w
                let asset = unsafe { reflect_asset.get_unchecked_mut(cell, handle) };
                asset.map(|asset| unsafe { PtrMut::new(NonNull::from(asset).cast()) })
            }
        }
        .ok_or(ReferenceError::Missing)
    }

    /// The data pointer of an allocated value, of the value's concrete type.
    fn allocated(id: &ReflectAllocationId) -> NonNull<u8> {
        // SAFETY: allocations are never null
        unsafe { NonNull::new_unchecked(id.get_ptr().cast()) }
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
                std::fmt::Display::fmt(entity, f)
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
