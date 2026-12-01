//! References into schema'd components: paths resolve to typed leaves, structs and arrays are [`ScriptStruct`]s read
//! and written whole.

use std::{any::TypeId, ptr::NonNull};

use bevy_ecs::ptr::{Ptr, PtrMut};
use bevy_reflect::{PartialReflect, ReflectFromPtr, TypeRegistry};

use super::{Resolved, SchemaScalar, SchemaType, ScriptStruct};
use crate::{
    InteropError, ReflectBase, ReflectReference, ScriptValue, WorldExtensions, WorldGuard,
};

impl SchemaScalar {
    /// A reference to the scalar at `ptr`.
    ///
    /// # Safety
    /// `ptr` points to an aligned scalar of this kind, valid and not mutably aliased for `'a`.
    unsafe fn reflect<'a>(self, ptr: *const u8) -> &'a dyn PartialReflect {
        // Safety: promised by the caller
        unsafe {
            match self {
                Self::F32 => &*ptr.cast::<f32>(),
                Self::F64 => &*ptr.cast::<f64>(),
                Self::I32 => &*ptr.cast::<i32>(),
                Self::I64 => &*ptr.cast::<i64>(),
                Self::U32 => &*ptr.cast::<u32>(),
                Self::Bool => &*ptr.cast::<bool>(),
            }
        }
    }

    /// A mutable reference to the scalar at `ptr`.
    ///
    /// # Safety
    /// `ptr` points to an aligned scalar of this kind, valid and not aliased for `'a`.
    unsafe fn reflect_mut<'a>(self, ptr: *mut u8) -> &'a mut dyn PartialReflect {
        // Safety: promised by the caller
        unsafe {
            match self {
                Self::F32 => &mut *ptr.cast::<f32>(),
                Self::F64 => &mut *ptr.cast::<f64>(),
                Self::I32 => &mut *ptr.cast::<i32>(),
                Self::I64 => &mut *ptr.cast::<i64>(),
                Self::U32 => &mut *ptr.cast::<u32>(),
                Self::Bool => &mut *ptr.cast::<bool>(),
            }
        }
    }
}

impl SchemaType {
    /// A reference to the leaf at `ptr`: a scalar, or an overlay type through `ReflectFromPtr`. `None` for structs and
    /// arrays.
    ///
    /// # Safety
    /// `ptr` points to a value of this type, valid and not mutably aliased for `'a`.
    unsafe fn reflect_leaf<'a>(
        &self,
        ptr: *const u8,
        registry: &TypeRegistry,
    ) -> Option<&'a dyn PartialReflect> {
        match self {
            // Safety: promised by the caller
            Self::Scalar(scalar) => Some(unsafe { scalar.reflect(ptr) }),
            Self::Overlay { type_id, .. } => {
                let from_ptr = registry.get_type_data::<ReflectFromPtr>(*type_id)?;
                // Safety: promised by the caller, the value is of `type_id`
                unsafe {
                    let ptr = Ptr::new(NonNull::new(ptr.cast_mut())?);
                    Some(from_ptr.ptr_as_reflect(ptr).as_partial_reflect())
                }
            }
            _ => None,
        }
    }

    /// [`Self::reflect_leaf`] for writing.
    ///
    /// # Safety
    /// `ptr` points to a value of this type, valid and not aliased for `'a`.
    unsafe fn reflect_leaf_mut<'a>(
        &self,
        ptr: *mut u8,
        registry: &TypeRegistry,
    ) -> Option<&'a mut dyn PartialReflect> {
        match self {
            // Safety: promised by the caller
            Self::Scalar(scalar) => Some(unsafe { scalar.reflect_mut(ptr) }),
            Self::Overlay { type_id, .. } => {
                let from_ptr = registry.get_type_data::<ReflectFromPtr>(*type_id)?;
                // Safety: promised by the caller, the value is of `type_id`
                unsafe {
                    let ptr = PtrMut::new(NonNull::new(ptr)?);
                    Some(from_ptr.ptr_as_reflect_mut(ptr).as_partial_reflect_mut())
                }
            }
            _ => None,
        }
    }
}

impl ReflectReference {
    /// Whether this reference points into a schema'd script component, see [`crate::schema`].
    pub fn is_schema_reference(&self) -> bool {
        self.base.type_id == TypeId::of::<ScriptStruct>()
    }

    /// Runs `f` with the address of the schema'd script component this reference points into and where its path leads
    /// there. `None` for other references.
    ///
    /// # Safety
    /// As [`Self::reflect_unsafe`] (`write`: [`Self::reflect_mut_unsafe`]): `f` accesses the component as those allow.
    unsafe fn with_schema<R>(
        &self,
        world: &WorldGuard,
        write: bool,
        f: impl FnOnce(*mut u8, Resolved<'_>) -> R,
    ) -> Result<Option<R>, InteropError> {
        if !self.is_schema_reference() {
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
        // Safety: the component's bytes, only read while `resolve` runs
        let bytes = unsafe { std::slice::from_raw_parts(ptr, schema.component.layout().size()) };
        let resolved = schema.component.resolve(bytes, self.reflect_path.parts());
        Ok(Some(f(ptr, resolved)))
    }

    /// [`Self::reflect_unsafe`] of schema'd components: a typed leaf, or [`ScriptStruct`] for structs and arrays.
    /// `None` for other references.
    ///
    /// # Safety
    /// As [`Self::reflect_unsafe`].
    pub(crate) unsafe fn schema_reflect<'w>(
        &self,
        world: &WorldGuard<'w>,
        registry: &TypeRegistry,
    ) -> Result<Option<Option<&'w dyn PartialReflect>>, InteropError> {
        let reflect = |base: *mut u8, resolved: Resolved<'_>| {
            let Resolved::At {
                ty,
                offset,
                consumed,
            } = resolved
            else {
                return None;
            };
            // Safety: the leaf is at `offset` in the component
            let Some(mut leaf) = (unsafe { ty.reflect_leaf(base.add(offset), registry) }) else {
                return Some(&ScriptStruct as &dyn PartialReflect);
            };
            for part in &self.reflect_path.parts()[consumed..] {
                leaf = part.reflect_element(leaf, registry).ok()??;
            }
            Some(leaf)
        };
        // Safety: promised by the caller
        unsafe { self.with_schema(world, false, reflect) }
    }

    /// [`Self::schema_reflect`] for writing.
    ///
    /// # Safety
    /// As [`Self::reflect_mut_unsafe`].
    pub(crate) unsafe fn schema_reflect_mut<'w>(
        &self,
        world: &WorldGuard<'w>,
        registry: &TypeRegistry,
    ) -> Result<Option<Option<&'w mut dyn PartialReflect>>, InteropError> {
        let reflect = |base: *mut u8, resolved: Resolved<'_>| {
            let Resolved::At {
                ty,
                offset,
                consumed,
            } = resolved
            else {
                return None;
            };
            // Safety: the leaf is at `offset` in the component, no other reference to it is alive
            let Some(mut leaf) = (unsafe { ty.reflect_leaf_mut(base.add(offset), registry) })
            else {
                // Safety: a zero sized value
                let script_struct = unsafe { &mut *NonNull::<ScriptStruct>::dangling().as_ptr() };
                return Some(script_struct as &mut dyn PartialReflect);
            };
            for part in &self.reflect_path.parts()[consumed..] {
                leaf = part.reflect_element_mut(leaf, registry).ok()??;
            }
            Some(leaf)
        };
        // Safety: promised by the caller
        unsafe { self.with_schema(world, true, reflect) }
    }

    /// Reads the struct or array of a schema'd script component this reference points to.
    pub fn read_script_struct(&self, world: WorldGuard) -> Result<ScriptValue, InteropError> {
        world.with_read_access_and_then(&self.base.base_id, || {
            let read = |base: *mut u8, resolved: Resolved<'_>| match resolved {
                Resolved::At { ty, offset, .. } if ty.is_script_struct() => {
                    // Safety: the struct's bytes, read access is claimed
                    let bytes =
                        unsafe { std::slice::from_raw_parts(base.add(offset), ty.layout().size()) };
                    Some(ty.read(bytes))
                }
                _ => None,
            };
            // Safety: read access is claimed
            let read = unsafe { self.with_schema(&world, false, read) }?;
            read.flatten().ok_or_else(|| {
                InteropError::reflection_path_error(
                    "not a struct or array of a schema'd component".into(),
                    Some(self.clone()),
                )
            })
        })
    }

    /// Writes `value` to the struct or array of a schema'd script component this reference points to, or appends it if
    /// the reference is one past an array's end (see [`SchemaType::write`]). Gives the value back for anything else,
    /// which is written by reflection.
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
            let write = |base: *mut u8, resolved: Resolved<'_>| {
                let (target, offset, push) = match resolved {
                    Resolved::At { ty, offset, .. } if ty.is_script_struct() => (ty, offset, false),
                    Resolved::End { array, offset } => (array, offset, true),
                    _ => return Ok(Some(value)),
                };
                // Safety: the target's bytes, write access is claimed
                let place = unsafe {
                    std::slice::from_raw_parts_mut(base.add(offset), target.layout().size())
                };
                // written to a copy first, so a failed write changes nothing
                let mut written = place.to_vec();
                match push {
                    true => target.push(&mut written, value, &world)?,
                    false => target.write(&mut written, value, &world)?,
                }
                place.copy_from_slice(&written);
                Ok(None)
            };
            // Safety: write access is claimed
            let written = unsafe { self.with_schema(&world, true, write) }?;
            written.unwrap_or(Ok(None))
        })
    }

    /// The number of items of the array of a schema'd script component this reference points to, `None` for anything
    /// else.
    pub fn script_struct_len(&self, world: WorldGuard) -> Result<Option<usize>, InteropError> {
        if !self.is_schema_reference() {
            return Ok(None);
        }
        world.with_read_access_and_then(&self.base.base_id, || {
            let len = |base: *mut u8, resolved: Resolved<'_>| match resolved {
                Resolved::At { ty, offset, .. } => {
                    // Safety: the part's bytes, read access is claimed
                    let bytes =
                        unsafe { std::slice::from_raw_parts(base.add(offset), ty.layout().size()) };
                    ty.array_len(bytes)
                }
                _ => None,
            };
            // Safety: read access is claimed
            let len = unsafe { self.with_schema(&world, false, len) }?;
            Ok(len.flatten())
        })
    }
}
