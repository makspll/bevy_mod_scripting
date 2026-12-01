//! New values of schema'd components, inserted into entities.

use std::{alloc::Layout, ptr::NonNull};

use bevy_ecs::{component::ComponentId, entity::Entity, ptr::OwningPtr};

use super::Schema;
use crate::{InteropError, WorldExtensions, WorldGuard};

/// A new value of a schema'd component, aligned, inserted with [`SchemaBytes::insert_into`].
pub struct SchemaBytes {
    ptr: NonNull<u8>,
    layout: Layout,
}

impl SchemaBytes {
    /// The default value of `schema`'s component.
    pub fn new(schema: &Schema) -> Self {
        let layout = schema.component.layout();
        let ptr = match layout.size() {
            // a dangling pointer at the alignment, for zero sized components
            0 => NonNull::new(std::ptr::without_provenance_mut(layout.align()))
                .unwrap_or(NonNull::dangling()),
            // Safety: the layout isn't zero sized
            _ => NonNull::new(unsafe { std::alloc::alloc(layout) })
                .unwrap_or_else(|| std::alloc::handle_alloc_error(layout)),
        };
        let mut bytes = Self { ptr, layout };
        bytes.bytes_mut().copy_from_slice(&schema.default);
        bytes
    }

    /// The bytes.
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        // Safety: the allocation is `layout.size()` bytes, initialized by `new`
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.layout.size()) }
    }

    /// Inserts the value as the component `component_id` of `entity`, which has the layout of this value's schema.
    pub fn insert_into(
        self,
        world: WorldGuard,
        entity: Entity,
        component_id: ComponentId,
    ) -> Result<(), InteropError> {
        world.with_world_mut(|world| {
            let mut entity_mut = world
                .get_entity_mut(entity)
                .map_err(|_| InteropError::missing_entity(entity))?;
            // Safety: the bytes are a value of the component's layout (registered for its schema), the world copies
            // them, schema'd components own nothing to drop
            unsafe { entity_mut.insert_by_id(component_id, OwningPtr::new(self.ptr)) };
            Ok(())
        })?
    }
}

impl Drop for SchemaBytes {
    fn drop(&mut self) {
        if self.layout.size() != 0 {
            // Safety: allocated by `new` with this layout
            unsafe { std::alloc::dealloc(self.ptr.as_ptr(), self.layout) };
        }
    }
}
