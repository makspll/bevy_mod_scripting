//! Addresses of components in storage for scripts which cache them (LuaJIT views), and the epoch telling whether a cached
//! address may still be used.
//!
//! A script caches `address` from [`WorldAccessGuard::view_target`] together with [`structural_epoch`]. The epoch is
//! bumped whenever the world may change structurally (a global write claim, through which spawn, insert, despawn and
//! command flushes go), after which every cached address must be looked up again: columns move when tables grow, rows
//! move when others are removed. Languages also bump their own epoch when they enter or leave script code, since Rust
//! code outside scripts changes the world without claims.
//!
//! The epoch is only bumped under exclusive world access (non-exclusive guards can't claim global writes), so nothing
//! reads it while it changes.
#![allow(unsafe_code)]

use std::{
    cell::UnsafeCell,
    sync::atomic::{AtomicU64, Ordering},
};

use bevy_ecs::{
    change_detection::{DetectChangesMut, Tick},
    component::{ComponentId, StorageType},
    entity::Entity,
};

use crate::{DynWorldAccessError, WorldAccessGuard, WorldAccessRange};

/// Starts at 1, so a zeroed cache never matches.
static STRUCTURAL_EPOCH: AtomicU64 = AtomicU64::new(1);

/// The structural epoch, see the [module docs](self). Its address is stable for the program's life: scripts may read it
/// as a `uint64_t`, only from the thread running them.
pub fn structural_epoch() -> &'static AtomicU64 {
    &STRUCTURAL_EPOCH
}

/// Invalidates every address cached by scripts, see the [module docs](self).
pub fn bump_structural_epoch() {
    STRUCTURAL_EPOCH.fetch_add(1, Ordering::Relaxed);
}

/// A new value no epoch had before, for languages marking their own entries into script code.
pub fn fresh_epoch() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// What a view points to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewBase {
    /// A component of an entity.
    Component(Entity, ComponentId),
    /// A resource.
    Resource(ComponentId),
}

impl ViewBase {
    fn component_id(self) -> ComponentId {
        match self {
            ViewBase::Component(_, id) | ViewBase::Resource(id) => id,
        }
    }
}

/// Where a component is in storage, see [`WorldAccessGuard::view_target`].
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ViewTarget {
    /// The component.
    pub address: *mut u8,
    /// Its changed tick, to be set to `this_run` by [`mark_changed`] after each write, or stored as a `u32` (see
    /// [`TICK_IS_U32`]). Null for read-only targets.
    pub changed_tick: *const UnsafeCell<Tick>,
    /// The tick of the running code.
    pub this_run: u32,
}

/// A component's access for views, checked once for many entities, see [`WorldAccessGuard::view_column`].
#[derive(Clone, Copy, Debug)]
pub struct ViewColumn {
    component_id: ComponentId,
    /// write access was claimed (and released): targets are writable where the archetype allows it
    writable: bool,
    storage_type: StorageType,
}

/// A [`Tick`] is a `u32` holding its value (`Tick::new(n)` stores `n`), so scripts may set a changed tick with a plain
/// 4-byte store. Checked at compile time: a type of 4 bytes, aligned to 4, has its only non-zero-sized field, the
/// `u32` `Tick::new` takes, at offset 0; and by a test that the bits are the value.
pub const TICK_IS_U32: () = assert!(
    size_of::<Tick>() == 4 && align_of::<Tick>() == 4 && size_of::<UnsafeCell<Tick>>() == 4
);

/// Sets a changed tick of a [`ViewTarget`].
///
/// # Safety
/// `changed_tick` came from a writable [`ViewTarget`] whose epochs are still current.
pub unsafe fn mark_changed(changed_tick: *const UnsafeCell<Tick>, this_run: u32) {
    // Safety: the tick is alive while the epochs are current, and no reference to it is held (scripts run single
    // threaded, Bevy only reads ticks while systems with access run)
    unsafe { *(*changed_tick).get() = Tick::new(this_run) }
}

impl WorldAccessGuard<'_> {
    /// The storage address of a component or resource, for scripts caching it. Claims access to it, as reading or (if
    /// `write`, and the guard allows it and the component is mutable) writing a reference would, then releases the
    /// claim: conflicts are found here, not on each later access. `None` if the entity or component doesn't exist.
    ///
    /// # Safety
    /// The returned addresses may only be used:
    /// - while [`structural_epoch`] is unchanged and the caller hasn't left the script code it was made in,
    /// - by script code on this thread, while no Rust reference to the component is alive (scripts and the functions
    ///   they call don't run at the same time),
    /// - for the component's type, and for writing only through a non-null `changed_tick`, each write followed by
    ///   [`mark_changed`].
    pub unsafe fn view_target(
        &self,
        base: ViewBase,
        write: bool,
    ) -> Result<Option<ViewTarget>, DynWorldAccessError> {
        let component_id = base.component_id();
        let entity = match base {
            ViewBase::Component(entity, _) => entity,
            // Safety: reads which entity holds the resource, not the resource
            ViewBase::Resource(_) => {
                match unsafe { self.as_unsafe_world_cell()?.resource_entities() }.get(component_id)
                {
                    Some(entity) => entity,
                    None => return Ok(None),
                }
            }
        };
        // Safety: promised by the caller
        unsafe {
            match self.view_column(component_id, write)? {
                Some(column) => self.view_target_in(&column, entity),
                None => Ok(None),
            }
        }
    }

    /// The part of [`Self::view_target`] which depends only on the component: claims access to it once for the targets
    /// of many entities, see [`Self::view_target_in`]. `None` if the component doesn't exist.
    pub fn view_column(
        &self,
        component_id: ComponentId,
        write: bool,
    ) -> Result<Option<ViewColumn>, DynWorldAccessError> {
        let cell = self.as_unsafe_world_cell()?;
        let Some(info) = cell.components().get_info(component_id) else {
            return Ok(None);
        };
        let writable = write && info.mutable() && self.claim_write_access(component_id);
        if writable {
            // Safety: claimed just above
            unsafe { self.release_access(component_id) };
        } else {
            self.with_read_access(component_id, || ())?;
        }
        Ok(Some(ViewColumn {
            component_id,
            writable,
            storage_type: info.storage_type(),
        }))
    }

    /// [`Self::view_target`] of `entity`'s component of `column`.
    ///
    /// # Safety
    /// As [`Self::view_target`].
    pub unsafe fn view_target_in(
        &self,
        column: &ViewColumn,
        entity: Entity,
    ) -> Result<Option<ViewTarget>, DynWorldAccessError> {
        let component_id = column.component_id;
        let cell = self.as_unsafe_world_cell()?;
        let writable = column.writable
            && self
                .check_archetype_access(entity, component_id, true)
                .is_ok();
        if !writable {
            self.check_archetype_access(entity, component_id, false)?;
        }
        let Ok(entity_cell) = cell.get_entity(entity) else {
            return Ok(None);
        };
        // Safety: access was checked above, nothing is borrowed: only addresses are taken. Written components get their
        // address from a mutable pointer, without marking them changed (each write does)
        let address = if writable {
            match unsafe { entity_cell.get_mut_by_id(component_id) } {
                Ok(mut component) => component.bypass_change_detection().as_ptr(),
                Err(_) => return Ok(None),
            }
        } else {
            match unsafe { entity_cell.get_by_id(component_id) } {
                Some(component) => component.as_ptr().cast_mut(),
                None => return Ok(None),
            }
        };
        let changed_tick = if writable {
            let location = entity_cell.location();
            // Safety: as above, the storages are only used to find the tick's address
            let storages = unsafe { cell.storages() };
            let tick = match column.storage_type {
                StorageType::Table => storages
                    .tables
                    .get(location.table_id)
                    .and_then(|table| table.get_changed_tick(component_id, location.table_row)),
                StorageType::SparseSet => storages
                    .sparse_sets
                    .get(component_id)
                    .and_then(|set| set.get_changed_tick(entity)),
            };
            match tick {
                Some(tick) => tick as *const UnsafeCell<Tick>,
                None => return Ok(None),
            }
        } else {
            std::ptr::null()
        };
        Ok(Some(ViewTarget {
            address,
            changed_tick,
            this_run: cell.change_tick().get(),
        }))
    }
}

/// Whether a global write claim may change the world structurally, see [`bump_structural_epoch`].
pub(crate) fn is_structural(key: &WorldAccessRange, write: bool) -> bool {
    write && matches!(key, WorldAccessRange::Global)
}

#[cfg(test)]
mod test {
    use std::{any::Any, cell::RefCell, rc::Rc};

    use bevy_ecs::{component::Component, world::World};

    use super::*;

    #[derive(Component)]
    struct Health(#[allow(dead_code, reason = "read through its address")] u32);

    /// The address of a component, its changed tick (none while it's claimed elsewhere), and the epoch global writes
    /// bump.
    #[test]
    fn targets_point_at_components() {
        let mut world = World::new();
        let entity = world.spawn(Health(7)).id();
        let empty = world.spawn_empty().id();
        let component = world.register_component::<Health>();
        let guard = WorldAccessGuard::new_exclusive(
            &mut world,
            std::array::from_fn(|_| Rc::new(RefCell::new(())) as Rc<RefCell<dyn Any>>),
        );

        // Safety: only read below, while the guard holds the world
        let target = unsafe { guard.view_target(ViewBase::Component(entity, component), true) }
            .unwrap()
            .unwrap();
        assert_eq!(unsafe { *(target.address as *const u32) }, 7);
        assert!(!target.changed_tick.is_null(), "writable");
        // Safety: as above, the tick of a writable target
        unsafe { mark_changed(target.changed_tick, target.this_run + 1) };

        assert!(
            unsafe { guard.view_target(ViewBase::Component(empty, component), true) }
                .unwrap()
                .is_none(),
            "no component"
        );

        // claimed for writing elsewhere: read-only, then not accessible
        assert!(guard.claim_read_access(component));
        let read_only = unsafe { guard.view_target(ViewBase::Component(entity, component), true) }
            .unwrap()
            .unwrap();
        assert!(read_only.changed_tick.is_null());
        // Safety: claimed just above
        unsafe { guard.release_access(component) };
        assert!(guard.claim_write_access(component));
        assert!(
            unsafe { guard.view_target(ViewBase::Component(entity, component), false) }.is_err()
        );
        // Safety: claimed just above
        unsafe { guard.release_access(component) };

        let before = structural_epoch().load(Ordering::Relaxed);
        guard.with_world_mut_access(|_| ()).unwrap();
        assert!(
            structural_epoch().load(Ordering::Relaxed) > before,
            "global writes bump"
        );
        drop(guard);
        let ticks = world.entity(entity).get_change_ticks::<Health>().unwrap();
        assert_eq!(
            ticks.changed,
            Tick::new(target.this_run + 1),
            "marked changed"
        );

        // `TICK_IS_U32`: the bits of a tick are its value
        let tick = Tick::new(0x1234_5678);
        // Safety: a `Tick` is 4 bytes (`TICK_IS_U32`), every byte initialized
        assert_eq!(
            unsafe { *(&tick as *const Tick as *const u32) },
            0x1234_5678
        );
    }
}
