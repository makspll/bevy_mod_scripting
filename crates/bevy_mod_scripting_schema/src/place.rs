//! Places: where a value is inside a root value, resolved against the [`Schema`] once and walked per access.
//!
//! Building a place (`holder.list[1].z`) looks every step up in the type tables. Steps reached by offset fold into one
//! pointer add, the others keep the reflection index resolved here:
//! ```text
//! build:  Holder.list[1].z  -> [Field(1), Element(Position(1)), Offset(8)], ends at f32, readable, writable
//! walk:   root pointer -> reflection field 1 -> List::get_mut(1) -> pointer to the Vec3 -> + 8 -> pointer to f32
//! ```
//! A place is a path only: which value is the root (a component, a resource, an allocation) and the right to access
//! it are the caller's.
//!
//! Every step's type is known when built. A variant field whose type differs between variants (`Result<T, E>`'s `0`)
//! is reached under its variant, `result.Ok[0]`: the variant is checked at walk, its field's type is fixed.

use core::{any::Any, ptr::NonNull};
use std::sync::Arc;

use bevy_ptr::{Ptr, PtrMut};
use bevy_reflect::{PartialReflect, ReflectMut, ReflectRef, TypeInfo};
use smallvec::SmallVec;

use crate::{Backing, Member, MemberKey, Schema, SchemaId, TypeIndex, TypeLayout, TypeTable};

/// A path from a value of a root type to a value inside it. See the [module docs](self).
#[derive(Clone, Debug)]
pub struct Place {
    schema: SchemaId,
    root_type: TypeIndex,
    end_type: TypeIndex,
    /// One is kept inline: most places are a root or a field reached by offset, and more make references larger than the
    /// 128 bytes moved without calling `memcpy`
    segments: SmallVec<[Segment; 1]>,
    readable: bool,
    writable: bool,
}

/// One step of a [`Place`], and the type it leads to.
#[derive(Clone, Debug)]
pub struct Segment {
    /// How to take the step
    pub step: Step,
    /// The type of the value the step leads to
    pub type_after: TypeIndex,
}

/// See [`Segment`].
#[derive(Clone, Debug)]
pub enum Step {
    /// Bytes to add to a pointer to a concrete value: consecutive field steps with offsets fold into one
    Offset(u32),
    /// A field by its reflection index (`Struct::field_at`, `TupleStruct::field`, `Tuple::field`)
    Field(u32),
    /// A field of an enum's active variant, one type whichever it is. Under a bare key (`shape.radius`), every variant
    /// having the field; under a variant's key (`shape.Rect.width`), that variant only. Errs if none is active.
    /// Pointing at a [`Member::Variant`] instead, the place ends at the variant (`shape.Rect`): checks it, stays at the
    /// enum; a field after it replaces the step
    VariantField {
        /// The [`Member::VariantFields`]' or [`Member::Variant`]'s position in the enum's table
        member_position: u32,
        /// The enum has a layout and every access an offset: by pointer, the active variant is read from the tag bytes.
        /// Else through reflection
        by_tag: bool,
    },
    /// An element of a list, array, map or set, by reflection
    Element(ElementKey),
}

/// Which element of a container a [`Step::Element`] reaches.
#[derive(Clone, Debug)]
pub enum ElementKey {
    /// For lists and arrays, 0-based
    Position(usize),
    /// For maps and sets, a value of the key type. Shared, so places clone cheaply: keys are never changed
    Key(Arc<dyn PartialReflect>),
}

/// Why a [`Place`] can't be built or walked.
#[derive(Debug)]
pub enum PlaceError {
    /// The type has no table
    NotInSchema(TypeIndex),
    /// The type has no field under the key (methods and elements aren't fields)
    NoSuchField {
        /// The type
        type_index: TypeIndex,
        /// The key looked up
        key: MemberKey,
    },
    /// The type has no elements
    NotAContainer(TypeIndex),
    /// A position given for a map or set, or a key for a list or array
    ElementKeyKind(TypeIndex),
    /// A map or set key of another type than the container's key type
    KeyTypeDiffers(TypeIndex),
    /// A position past an array's end
    OutOfBounds {
        /// The array
        type_index: TypeIndex,
        /// The position
        position: usize,
    },
    /// Offsets past `u32::MAX`
    OffsetOverflow(TypeIndex),
    /// The value has no such field or element at access time: a position past a list's end, a key not in a map, or a
    /// reflected value which isn't the kind its table says
    ValueMissing(TypeIndex),
    /// The variant holding the field isn't the active one
    VariantNotActive {
        /// The enum
        type_index: TypeIndex,
        /// The field
        key: MemberKey,
    },
    /// A step along the place isn't readable
    NotReadable,
    /// A step along the place isn't writable
    NotWritable,
    /// Reached by reflection, the value isn't of the concrete type its table is for (e.g. a `DynamicStruct` stand-in), so
    /// a pointer to it, and offsets into it, would be wrong
    NotConcrete(TypeIndex),
    /// The type isn't [`Backing::Rust`], so a value of it reached by offset can't go on by reflection
    NoReflectFromPtr(TypeIndex),
    /// The place was built against another schema, whose type indices mean other types
    OtherSchema,
}

impl core::fmt::Display for PlaceError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "invalid place: {self:?}")
    }
}

impl core::error::Error for PlaceError {}

impl Place {
    /// The place of a whole value of `root_type`, in `schema`.
    #[inline]
    pub fn root(schema: &Schema, root_type: TypeIndex) -> Self {
        Self {
            schema: schema.id(),
            root_type,
            end_type: root_type,
            segments: SmallVec::new(),
            readable: true,
            writable: true,
        }
    }

    /// The place of the whole root value this place goes on from.
    #[inline]
    pub fn to_root(&self) -> Self {
        Self {
            schema: self.schema,
            root_type: self.root_type,
            end_type: self.root_type,
            segments: SmallVec::new(),
            readable: true,
            writable: true,
        }
    }

    /// The schema the place was built against, the only one it walks with.
    pub fn schema(&self) -> SchemaId {
        self.schema
    }

    /// [`PlaceError::OtherSchema`] unless `schema` is the place's.
    #[inline]
    fn check_schema(&self, schema: &Schema) -> Result<(), PlaceError> {
        match self.schema.matches(schema.id()) {
            true => Ok(()),
            false => Err(PlaceError::OtherSchema),
        }
    }

    /// The type of the root value.
    pub fn root_type(&self) -> TypeIndex {
        self.root_type
    }

    /// The type of the value the place reaches.
    pub fn end_type(&self) -> TypeIndex {
        self.end_type
    }

    /// The steps from the root.
    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    /// Every step is readable.
    pub fn readable(&self) -> bool {
        self.readable
    }

    /// Every step is writable: a step's access covers everything reached through it.
    pub fn writable(&self) -> bool {
        self.writable
    }

    /// Steps into the field `key` of the value here.
    #[inline]
    pub fn field(&mut self, schema: &Schema, key: MemberKey) -> Result<(), PlaceError> {
        self.check_schema(schema)?;
        let type_table = type_table(schema, self.end_type)?;
        let member_position = type_table.member_position(key);
        match member_position.and_then(|position| type_table.members.get(position)) {
            // inline: most steps are fields, most fields offsets
            Some((_, Member::Field(field))) => {
                self.restrict(field.readable, field.writable);
                match field.offset_in_type {
                    Some(offset_in_type) => self.push_offset(offset_in_type, field.field_type)?,
                    None => self.segments.push(Segment {
                        step: Step::Field(field.field_index),
                        type_after: field.field_type,
                    }),
                }
                self.end_type = field.field_type;
                Ok(())
            }
            _ => self.variant_or_its_field(type_table, key, member_position),
        }
    }

    /// [`Place::field`] for members other than struct fields, currently: variants, variant fields, or an error.
    #[inline(never)]
    fn variant_or_its_field(
        &mut self,
        type_table: &TypeTable,
        key: MemberKey,
        member_position: Option<usize>,
    ) -> Result<(), PlaceError> {
        let type_index = type_table.type_index;
        // after a variant (`shape.Rect`), one of its fields: looked up under the variant's key
        let checked_variant = self.checked_variant(type_table);
        let (key, member_position) = match checked_variant {
            Some(variant_index) => {
                let key_in_variant = key
                    .in_variant(variant_index)
                    .ok_or(PlaceError::NoSuchField { type_index, key })?;
                (key_in_variant, type_table.member_position(key_in_variant))
            }
            None => (key, member_position),
        };
        let no_such_field = || PlaceError::NoSuchField { type_index, key };
        let member_position_u32 = member_position
            .and_then(|position| u32::try_from(position).ok())
            .ok_or_else(no_such_field)?;
        match member_position.and_then(|position| type_table.members.get(position)) {
            Some((_, Member::Variant { .. })) => {
                self.segments.push(Segment {
                    step: Step::VariantField {
                        member_position: member_position_u32,
                        by_tag: type_table.supports_tag_operations(),
                    },
                    type_after: type_index,
                });
            }
            // one type for every access, see `Member::VariantFields`
            Some((_, Member::VariantFields(accesses))) => {
                let field_type = accesses.first().ok_or_else(no_such_field)?.field_type;
                for access in accesses.iter() {
                    self.restrict(access.readable, access.writable);
                }
                let segment = Segment {
                    step: Step::VariantField {
                        member_position: member_position_u32,
                        by_tag: type_table.supports_tag_operations()
                            && accesses
                                .iter()
                                .all(|access| access.offset_in_type.is_some()),
                    },
                    type_after: field_type,
                };
                match (checked_variant, self.segments.last_mut()) {
                    // the variant field checks the variant: it takes the check's place
                    (Some(_), Some(last)) => *last = segment,
                    _ => self.segments.push(segment),
                }
                self.end_type = field_type;
            }
            _ => return Err(no_such_field()),
        }
        Ok(())
    }

    /// The variant the place ends at, checked only (`shape.Rect`): its last step points at a [`Member::Variant`] of the
    /// enum here.
    fn checked_variant(&self, type_table: &TypeTable) -> Option<u32> {
        match self.segments.last()? {
            Segment {
                step: Step::VariantField {
                    member_position, ..
                },
                type_after,
            } if *type_after == type_table.type_index => {
                match type_table.members.get(*member_position as usize)? {
                    (_, Member::Variant { variant_index, .. }) => Some(*variant_index),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Steps into the element `key` of the container here. Array positions are checked now, and reached by offset when
    /// the element type has a layout.
    pub fn element(&mut self, schema: &Schema, key: ElementKey) -> Result<(), PlaceError> {
        self.check_schema(schema)?;
        let type_index = self.end_type;
        let Some(Member::Element(element)) =
            type_table(schema, type_index)?.member(MemberKey::Element)
        else {
            return Err(PlaceError::NotAContainer(type_index));
        };
        let element = *element;
        match (&key, element.key_type) {
            (ElementKey::Position(position), None) => {
                if let Some(array_length) = element.array_length {
                    if *position >= array_length as usize {
                        return Err(PlaceError::OutOfBounds {
                            type_index,
                            position: *position,
                        });
                    }
                    if let Some(element_layout) = &type_table(schema, element.element_type)?.layout
                    {
                        let offset = u32::try_from(*position)
                            .ok()
                            .and_then(|position| position.checked_mul(element_layout.size_of_type))
                            .ok_or(PlaceError::OffsetOverflow(type_index))?;
                        self.restrict(element.readable, element.writable);
                        self.push_offset(offset, element.element_type)?;
                        self.end_type = element.element_type;
                        return Ok(());
                    }
                }
            }
            (ElementKey::Key(key_value), Some(key_type)) => {
                let represented_type_id = (**key_value)
                    .get_represented_type_info()
                    .map(TypeInfo::type_id);
                if represented_type_id.is_none()
                    || represented_type_id != type_table(schema, key_type)?.type_id()
                {
                    return Err(PlaceError::KeyTypeDiffers(type_index));
                }
            }
            _ => return Err(PlaceError::ElementKeyKind(type_index)),
        }
        self.restrict(element.readable, element.writable);
        self.segments.push(Segment {
            step: Step::Element(key),
            type_after: element.element_type,
        });
        self.end_type = element.element_type;
        Ok(())
    }

    /// Walks from `root` to a pointer to the place's value, of type [`Place::end_type`], for reading.
    ///
    /// # Safety
    /// `root` points to a value of [`Place::root_type`] (in the place's schema, checked to be `schema`), valid for `'w`
    /// and not written during `'w`.
    #[inline]
    pub unsafe fn walk_to_pointer<'w>(
        &self,
        schema: &Schema,
        root: Ptr<'w>,
    ) -> Result<Ptr<'w>, PlaceError> {
        self.check_schema(schema)?;
        if !self.readable {
            return Err(PlaceError::NotReadable);
        }
        // SAFETY: offsets as for `Step::Offset` in `walk_steps`; the rest the caller's
        unsafe {
            match self.segments.as_slice() {
                // most field paths fold into one offset: no loop, no frame
                [
                    Segment {
                        step: Step::Offset(offset),
                        ..
                    },
                ] => Ok(root.byte_add(*offset as usize)),
                // a leading offset (the fields of a type with a layout) here, the rest in the loop
                [
                    Segment {
                        step: Step::Offset(offset),
                        type_after,
                    },
                    rest @ ..,
                ] => Self::walk_steps(
                    schema,
                    root.byte_add(*offset as usize),
                    *type_after,
                    rest,
                    Cursor::into_pointer,
                ),
                segments => {
                    Self::walk_steps(schema, root, self.root_type, segments, Cursor::into_pointer)
                }
            }
        }
    }

    /// Walks from `root` to the place's value as reflection, for reading. Unlike a cast of [`Place::walk_to_pointer`]'s
    /// pointer, also reaches types without a `ReflectFromPtr` (tuples, arrays) inside a type which has one.
    ///
    /// # Safety
    /// As for [`Place::walk_to_pointer`].
    pub unsafe fn walk_to_reflected<'w>(
        &self,
        schema: &Schema,
        root: Ptr<'w>,
    ) -> Result<&'w dyn PartialReflect, PlaceError> {
        self.check_schema(schema)?;
        if !self.readable {
            return Err(PlaceError::NotReadable);
        }
        // SAFETY: the caller's
        unsafe {
            Self::walk_steps(
                schema,
                root,
                self.root_type,
                &self.segments,
                Cursor::into_reflected,
            )
        }
    }

    /// Walks `segments` from `root`, a value of `root_type`, then `finish`es with the cursor and its type; access
    /// checked. Generic, so compiled in the calling crate: what it calls has to be `#[inline]` (walks are about 40% slower
    /// otherwise).
    ///
    /// # Safety
    /// As for [`Place::walk_to_pointer`], for `root` of `root_type`.
    #[inline(never)]
    unsafe fn walk_steps<'w, T>(
        schema: &Schema,
        root: Ptr<'w>,
        root_type: TypeIndex,
        segments: &[Segment],
        finish: impl FnOnce(Cursor<'w>, &Schema, TypeIndex) -> Result<T, PlaceError>,
    ) -> Result<T, PlaceError> {
        let mut cursor = Cursor::Pointer(root);
        let mut current_type = root_type;
        for segment in segments {
            cursor = match &segment.step {
                Step::Offset(offset) => {
                    let pointer = cursor.into_pointer(schema, current_type)?;
                    // SAFETY: offsets come from the layouts of the concrete types along the way, so they stay in the value
                    Cursor::Pointer(unsafe { pointer.byte_add(*offset as usize) })
                }
                Step::Field(field_index) => {
                    let value = cursor.into_reflected(schema, current_type)?;
                    let field = match value.reflect_ref() {
                        ReflectRef::Struct(value) => value.field_at(*field_index as usize),
                        ReflectRef::TupleStruct(value) => value.field(*field_index as usize),
                        ReflectRef::Tuple(value) => value.field(*field_index as usize),
                        _ => None,
                    };
                    Cursor::Reflected(field.ok_or(PlaceError::ValueMissing(current_type))?)
                }
                Step::VariantField {
                    member_position,
                    by_tag,
                } => {
                    let (layout, key, member) =
                        variant_member(schema, current_type, *member_position)?;
                    match (member, cursor, layout) {
                        (
                            VariantMember::Fields(accesses),
                            Cursor::Pointer(pointer),
                            Some(layout),
                        ) if *by_tag => {
                            let offset = offset_of_active_variant_field(
                                layout,
                                current_type,
                                *key,
                                accesses,
                                pointer.as_ptr(),
                            )?;
                            // SAFETY: as for `Step::Offset`
                            Cursor::Pointer(unsafe { pointer.byte_add(offset as usize) })
                        }
                        (VariantMember::Fields(accesses), cursor, _) => {
                            let value = cursor.into_reflected(schema, current_type)?;
                            Cursor::Reflected(reflected_variant_field(
                                value,
                                current_type,
                                *key,
                                accesses,
                            )?)
                        }
                        // the place ends at the variant: check it, stay at the enum
                        (VariantMember::Check(variant_index), cursor, layout) => {
                            let (active, cursor) = match (cursor, layout) {
                                (Cursor::Pointer(pointer), Some(layout)) if *by_tag => (
                                    variant_is_active(layout, variant_index, pointer.as_ptr()),
                                    Cursor::Pointer(pointer),
                                ),
                                (cursor, _) => {
                                    let value = cursor.into_reflected(schema, current_type)?;
                                    (
                                        is_active_variant(value, variant_index),
                                        Cursor::Reflected(value),
                                    )
                                }
                            };
                            if !active {
                                return Err(PlaceError::VariantNotActive {
                                    type_index: current_type,
                                    key: *key,
                                });
                            }
                            cursor
                        }
                    }
                }
                Step::Element(key) => {
                    let value = cursor.into_reflected(schema, current_type)?;
                    let element = match (value.reflect_ref(), key) {
                        (ReflectRef::List(list), ElementKey::Position(position)) => {
                            list.get(*position)
                        }
                        (ReflectRef::Array(array), ElementKey::Position(position)) => {
                            array.get(*position)
                        }
                        (ReflectRef::Map(map), ElementKey::Key(key)) => map.get(&**key),
                        (ReflectRef::Set(set), ElementKey::Key(key)) => set.get(&**key),
                        _ => None,
                    };
                    Cursor::Reflected(element.ok_or(PlaceError::ValueMissing(current_type))?)
                }
            };
            current_type = segment.type_after;
        }
        finish(cursor, schema, current_type)
    }

    /// Walks from `root` to a pointer to the place's value, of type [`Place::end_type`], for writing.
    ///
    /// # Safety
    /// `root` points to a value of [`Place::root_type`] (in the place's schema, checked to be `schema`), valid for `'w`
    /// and not accessed otherwise during `'w`.
    #[inline]
    pub unsafe fn walk_to_pointer_mut<'w>(
        &self,
        schema: &Schema,
        root: PtrMut<'w>,
    ) -> Result<PtrMut<'w>, PlaceError> {
        self.check_schema(schema)?;
        if !self.writable {
            return Err(PlaceError::NotWritable);
        }
        // SAFETY: as for `walk_to_pointer`
        unsafe {
            match self.segments.as_slice() {
                [
                    Segment {
                        step: Step::Offset(offset),
                        ..
                    },
                ] => Ok(root.byte_add(*offset as usize)),
                [
                    Segment {
                        step: Step::Offset(offset),
                        type_after,
                    },
                    rest @ ..,
                ] => Self::walk_steps_mut(
                    schema,
                    root.byte_add(*offset as usize),
                    *type_after,
                    rest,
                    CursorMut::into_pointer,
                ),
                segments => Self::walk_steps_mut(
                    schema,
                    root,
                    self.root_type,
                    segments,
                    CursorMut::into_pointer,
                ),
            }
        }
    }

    /// [`Place::walk_to_reflected`], for writing.
    ///
    /// # Safety
    /// As for [`Place::walk_to_pointer_mut`].
    pub unsafe fn walk_to_reflected_mut<'w>(
        &self,
        schema: &Schema,
        root: PtrMut<'w>,
    ) -> Result<&'w mut dyn PartialReflect, PlaceError> {
        self.check_schema(schema)?;
        if !self.writable {
            return Err(PlaceError::NotWritable);
        }
        // SAFETY: the caller's
        unsafe {
            Self::walk_steps_mut(
                schema,
                root,
                self.root_type,
                &self.segments,
                CursorMut::into_reflected,
            )
        }
    }

    /// [`Place::walk_steps`], for writing.
    ///
    /// # Safety
    /// As for [`Place::walk_to_pointer_mut`], for `root` of `root_type`.
    #[inline(never)]
    unsafe fn walk_steps_mut<'w, T>(
        schema: &Schema,
        root: PtrMut<'w>,
        root_type: TypeIndex,
        segments: &[Segment],
        finish: impl FnOnce(CursorMut<'w>, &Schema, TypeIndex) -> Result<T, PlaceError>,
    ) -> Result<T, PlaceError> {
        let mut cursor = CursorMut::Pointer(root);
        let mut current_type = root_type;
        for segment in segments {
            cursor = match &segment.step {
                Step::Offset(offset) => {
                    let pointer = cursor.into_pointer(schema, current_type)?;
                    // SAFETY: offsets come from the layouts of the concrete types along the way, so they stay in the value
                    CursorMut::Pointer(unsafe { pointer.byte_add(*offset as usize) })
                }
                Step::Field(field_index) => {
                    let value = cursor.into_reflected(schema, current_type)?;
                    let field = match value.reflect_mut() {
                        ReflectMut::Struct(value) => value.field_at_mut(*field_index as usize),
                        ReflectMut::TupleStruct(value) => value.field_mut(*field_index as usize),
                        ReflectMut::Tuple(value) => value.field_mut(*field_index as usize),
                        _ => None,
                    };
                    CursorMut::Reflected(field.ok_or(PlaceError::ValueMissing(current_type))?)
                }
                Step::VariantField {
                    member_position,
                    by_tag,
                } => {
                    let (layout, key, member) =
                        variant_member(schema, current_type, *member_position)?;
                    match (member, cursor, layout) {
                        (
                            VariantMember::Fields(accesses),
                            CursorMut::Pointer(pointer),
                            Some(layout),
                        ) if *by_tag => {
                            let offset = offset_of_active_variant_field(
                                layout,
                                current_type,
                                *key,
                                accesses,
                                pointer.as_ptr(),
                            )?;
                            // SAFETY: as for `Step::Offset`
                            CursorMut::Pointer(unsafe { pointer.byte_add(offset as usize) })
                        }
                        (VariantMember::Fields(accesses), cursor, _) => {
                            let value = cursor.into_reflected(schema, current_type)?;
                            CursorMut::Reflected(reflected_variant_field_mut(
                                value,
                                current_type,
                                *key,
                                accesses,
                            )?)
                        }
                        // the place ends at the variant: check it, stay at the enum
                        (VariantMember::Check(variant_index), cursor, layout) => {
                            let (active, cursor) = match (cursor, layout) {
                                (CursorMut::Pointer(pointer), Some(layout)) if *by_tag => (
                                    variant_is_active(layout, variant_index, pointer.as_ptr()),
                                    CursorMut::Pointer(pointer),
                                ),
                                (cursor, _) => {
                                    let value = cursor.into_reflected(schema, current_type)?;
                                    (
                                        is_active_variant(&*value, variant_index),
                                        CursorMut::Reflected(value),
                                    )
                                }
                            };
                            if !active {
                                return Err(PlaceError::VariantNotActive {
                                    type_index: current_type,
                                    key: *key,
                                });
                            }
                            cursor
                        }
                    }
                }
                Step::Element(key) => {
                    let value = cursor.into_reflected(schema, current_type)?;
                    let element = match (value.reflect_mut(), key) {
                        (ReflectMut::List(list), ElementKey::Position(position)) => {
                            list.get_mut(*position)
                        }
                        (ReflectMut::Array(array), ElementKey::Position(position)) => {
                            array.get_mut(*position)
                        }
                        (ReflectMut::Map(map), ElementKey::Key(key)) => map.get_mut(&**key),
                        // sets have no mutable access, their elements aren't writable
                        _ => None,
                    };
                    CursorMut::Reflected(element.ok_or(PlaceError::ValueMissing(current_type))?)
                }
            };
            current_type = segment.type_after;
        }
        finish(cursor, schema, current_type)
    }

    #[inline]
    fn restrict(&mut self, readable: bool, writable: bool) {
        self.readable &= readable;
        self.writable &= writable;
    }

    #[inline]
    fn push_offset(&mut self, offset: u32, type_after: TypeIndex) -> Result<(), PlaceError> {
        if let Some(Segment {
            step: Step::Offset(folded),
            type_after: folded_type,
        }) = self.segments.last_mut()
        {
            *folded = folded
                .checked_add(offset)
                .ok_or(PlaceError::OffsetOverflow(type_after))?;
            *folded_type = type_after;
        } else {
            self.segments.push(Segment {
                step: Step::Offset(offset),
                type_after,
            });
        }
        Ok(())
    }
}

/// Where a walk is: at a pointer to a concrete value, or at a reflected value.
enum Cursor<'w> {
    Pointer(Ptr<'w>),
    Reflected(&'w dyn PartialReflect),
}

impl<'w> Cursor<'w> {
    #[inline]
    fn into_pointer(self, schema: &Schema, type_index: TypeIndex) -> Result<Ptr<'w>, PlaceError> {
        match self {
            Cursor::Pointer(pointer) => Ok(pointer),
            Cursor::Reflected(value) => {
                let any = concrete_any(
                    // upcast, not a call to `as_any`
                    value.try_as_reflect().map(|value| value as &dyn Any),
                    schema,
                    type_index,
                )?;
                // SAFETY: from a reference, so non-null, aligned and valid for 'w
                Ok(unsafe { Ptr::new(NonNull::from(any).cast()) })
            }
        }
    }

    #[inline]
    fn into_reflected(
        self,
        schema: &Schema,
        type_index: TypeIndex,
    ) -> Result<&'w dyn PartialReflect, PlaceError> {
        match self {
            Cursor::Pointer(pointer) => {
                let reflect_from_ptr = reflect_from_ptr(schema, type_index)?;
                // SAFETY: the pointer is to a value of `type_index`, the type the cast was built for, valid for 'w
                // upcast, not a call to `as_partial_reflect`
                Ok(
                    unsafe { &*reflect_from_ptr(pointer.as_ptr().cast_mut().cast()) }
                        as &dyn PartialReflect,
                )
            }
            Cursor::Reflected(value) => Ok(value),
        }
    }
}

/// [`Cursor`], for writing.
enum CursorMut<'w> {
    Pointer(PtrMut<'w>),
    Reflected(&'w mut dyn PartialReflect),
}

impl<'w> CursorMut<'w> {
    #[inline]
    fn into_pointer(
        self,
        schema: &Schema,
        type_index: TypeIndex,
    ) -> Result<PtrMut<'w>, PlaceError> {
        match self {
            CursorMut::Pointer(pointer) => Ok(pointer),
            CursorMut::Reflected(value) => {
                let table_type_id = type_table(schema, type_index)?.type_id();
                let any = value
                    .try_as_reflect_mut()
                    .map(|value| value as &mut dyn Any)
                    .filter(|any| Some(<dyn Any>::type_id(&**any)) == table_type_id)
                    .ok_or(PlaceError::NotConcrete(type_index))?;
                // SAFETY: from a mutable reference, so non-null, aligned, valid and unaliased for 'w
                Ok(unsafe { PtrMut::new(NonNull::from(any).cast()) })
            }
        }
    }

    #[inline]
    fn into_reflected(
        self,
        schema: &Schema,
        type_index: TypeIndex,
    ) -> Result<&'w mut dyn PartialReflect, PlaceError> {
        match self {
            CursorMut::Pointer(pointer) => {
                let reflect_from_ptr = reflect_from_ptr(schema, type_index)?;
                // SAFETY: the pointer is to a value of `type_index`, the type the cast was built for, valid and
                // unaliased for 'w
                Ok(unsafe { &mut *reflect_from_ptr(pointer.as_ptr().cast()) }
                    as &mut dyn PartialReflect)
            }
            CursorMut::Reflected(value) => Ok(value),
        }
    }
}

#[inline]
fn type_table(schema: &Schema, type_index: TypeIndex) -> Result<&TypeTable, PlaceError> {
    schema
        .type_table(type_index)
        .ok_or(PlaceError::NotInSchema(type_index))
}

#[inline]
fn reflect_from_ptr(
    schema: &Schema,
    type_index: TypeIndex,
) -> Result<fn(*mut ()) -> *mut dyn bevy_reflect::Reflect, PlaceError> {
    match type_table(schema, type_index)?.backing {
        Backing::Rust {
            reflect_from_ptr, ..
        } => Ok(reflect_from_ptr),
        Backing::ReflectionOnly { .. } | Backing::Script => {
            Err(PlaceError::NoReflectFromPtr(type_index))
        }
    }
}

/// `any` if it is of the concrete type of `type_index`'s table.
#[inline]
fn concrete_any<'a>(
    any: Option<&'a dyn Any>,
    schema: &Schema,
    type_index: TypeIndex,
) -> Result<&'a dyn Any, PlaceError> {
    let table_type_id = type_table(schema, type_index)?.type_id();
    any.filter(|any| Some(<dyn Any>::type_id(*any)) == table_type_id)
        .ok_or(PlaceError::NotConcrete(type_index))
}

/// What a [`Step::VariantField`] points at.
enum VariantMember<'s> {
    /// A variant field's accesses: check the variant, go to the field
    Fields(&'s [crate::VariantFieldAccess]),
    /// A variant: check it only
    Check(u32),
}

/// The enum's layout and the member at `member_position` in `type_index`'s table, with its key: an index, no lookup.
#[inline]
fn variant_member(
    schema: &Schema,
    type_index: TypeIndex,
    member_position: u32,
) -> Result<(Option<&TypeLayout>, &MemberKey, VariantMember<'_>), PlaceError> {
    let type_table = type_table(schema, type_index)?;
    let (key, member) = match type_table.members.get(member_position as usize) {
        Some((key, Member::VariantFields(accesses))) => (key, VariantMember::Fields(accesses)),
        Some((key, Member::Variant { variant_index, .. })) => {
            (key, VariantMember::Check(*variant_index))
        }
        // a place built on another schema
        _ => return Err(PlaceError::NotInSchema(type_index)),
    };
    Ok((type_table.layout.as_ref(), key, member))
}

/// The offset of the field in the active variant, read from the enum's tag bytes at `enum_bytes`. Checks only the
/// variants that have the field (usually one), not every variant.
#[inline]
fn offset_of_active_variant_field(
    layout: &TypeLayout,
    type_index: TypeIndex,
    key: MemberKey,
    accesses: &[crate::VariantFieldAccess],
    enum_bytes: *const u8,
) -> Result<u32, PlaceError> {
    for access in accesses {
        if let (true, Some(offset_in_type)) = (
            variant_is_active(layout, access.variant_index, enum_bytes),
            access.offset_in_type,
        ) {
            return Ok(offset_in_type);
        }
    }
    Err(PlaceError::VariantNotActive { type_index, key })
}

/// Whether `variant_index` is the active variant, read from the enum's tag bytes at `enum_bytes`.
#[inline]
fn variant_is_active(layout: &TypeLayout, variant_index: u32, enum_bytes: *const u8) -> bool {
    // SAFETY: the tag bytes are inside the enum and initialized in every value of it: a tagged enum's variants share
    // the tag, a niche enum's tags are values of the untagged variant's field
    let tag_matches_at = |variant: &bevy_mod_scripting_ffi::layout::VariantBytes| unsafe {
        tag_matches(enum_bytes.add(variant.tag_offset), variant.tag)
    };
    let Some(variant) = layout.variant_tags.get(variant_index as usize) else {
        return false;
    };
    if variant.tag.is_empty() {
        // the untagged variant of a niche enum: every value whose tag bytes match no other variant's tag
        !layout
            .variant_tags
            .iter()
            .any(|other| !other.tag.is_empty() && tag_matches_at(other))
    } else {
        tag_matches_at(variant)
    }
}

/// Whether `variant_index` is the active variant of the reflected enum.
#[inline]
fn is_active_variant(value: &dyn PartialReflect, variant_index: u32) -> bool {
    matches!(value.reflect_ref(), ReflectRef::Enum(value) if value.variant_index() == variant_index as usize)
}

/// Whether the bytes at `tag_bytes` are `tag`: one load and compare for tags of 1, 2, 4 or 8 bytes (discriminants and
/// niche values), not a `memcmp` call.
///
/// # Safety
/// `tag.len()` bytes at `tag_bytes` are readable and initialized.
#[inline]
unsafe fn tag_matches(tag_bytes: *const u8, tag: &[u8]) -> bool {
    /// # Safety
    /// As for `tag_matches`, with `N` bytes.
    #[inline]
    unsafe fn read<const N: usize>(tag_bytes: *const u8) -> [u8; N] {
        // SAFETY: the caller's
        unsafe { tag_bytes.cast::<[u8; N]>().read_unaligned() }
    }
    // SAFETY: each read is of `tag.len()` bytes
    unsafe {
        match tag.len() {
            1 => read::<1>(tag_bytes) == tag[..1],
            2 => read::<2>(tag_bytes) == tag[..2],
            4 => read::<4>(tag_bytes) == tag[..4],
            8 => read::<8>(tag_bytes) == tag[..8],
            length => core::slice::from_raw_parts(tag_bytes, length) == tag,
        }
    }
}

/// The field in the active variant, by reflection.
fn reflected_variant_field<'w>(
    value: &'w dyn PartialReflect,
    type_index: TypeIndex,
    key: MemberKey,
    accesses: &[crate::VariantFieldAccess],
) -> Result<&'w dyn PartialReflect, PlaceError> {
    let ReflectRef::Enum(value) = value.reflect_ref() else {
        return Err(PlaceError::ValueMissing(type_index));
    };
    let access = accesses
        .iter()
        .find(|access| access.variant_index as usize == value.variant_index())
        .ok_or(PlaceError::VariantNotActive { type_index, key })?;
    value
        .field_at(access.field_index as usize)
        .ok_or(PlaceError::ValueMissing(type_index))
}

/// [`reflected_variant_field`], for writing.
fn reflected_variant_field_mut<'w>(
    value: &'w mut dyn PartialReflect,
    type_index: TypeIndex,
    key: MemberKey,
    accesses: &[crate::VariantFieldAccess],
) -> Result<&'w mut dyn PartialReflect, PlaceError> {
    let ReflectMut::Enum(value) = value.reflect_mut() else {
        return Err(PlaceError::ValueMissing(type_index));
    };
    let access = accesses
        .iter()
        .find(|access| access.variant_index as usize == value.variant_index())
        .ok_or(PlaceError::VariantNotActive { type_index, key })?;
    value
        .field_at_mut(access.field_index as usize)
        .ok_or(PlaceError::ValueMissing(type_index))
}

#[cfg(test)]
mod test {
    use std::{any::TypeId, collections::BTreeMap, mem::offset_of, num::NonZeroU32};

    use bevy_math::{Dir3, Rect, Vec3};
    use bevy_mod_scripting_ffi::register_overlays;
    use bevy_reflect::{Reflect, TypeRegistry};

    use super::*;
    use crate::{
        LayoutSource, sources::reflection::insert_registered_types, type_table::MemberSlots,
    };

    #[derive(Reflect)]
    struct Holder {
        rect: Rect,
        list: Vec<Vec3>,
        array: [Vec3; 2],
        map: BTreeMap<u32, Vec3>,
        maybe: Option<Vec3>,
        direction: Dir3,
    }

    /// A step as a script writes it
    enum Path {
        Name(&'static str),
        Index(u32),
        Element(ElementKey),
    }

    #[test]
    fn places_fold_offsets_and_walk_to_values() {
        let mut registry = TypeRegistry::new();
        registry.register::<Holder>();
        registry.register::<Result<Vec3, Rect>>();
        register_overlays(&mut registry);
        let mut schema = Schema::default();
        assert!(
            insert_registered_types(&mut schema, &registry, &mut bevy_ecs::world::World::new())
                .is_empty()
        );
        schema.finalize_tables();

        let type_index_of = |type_id: TypeId| schema.type_index_of(type_id).unwrap();
        let place_from = |root_type: TypeIndex, path: Vec<Path>| {
            let mut place = Place::root(&schema, root_type);
            for step in path {
                match step {
                    Path::Name(name) => {
                        let key = MemberKey::Name(schema.symbols().symbol_of(name).unwrap());
                        place.field(&schema, key)
                    }
                    Path::Index(index) => place.field(&schema, MemberKey::Index(index)),
                    Path::Element(key) => place.element(&schema, key),
                }?;
            }
            Ok::<_, PlaceError>(place)
        };
        let holder_type = type_index_of(TypeId::of::<Holder>());
        let place = |path: Vec<Path>| place_from(holder_type, path);
        let steps = |place: &Place| -> Vec<String> {
            place
                .segments()
                .iter()
                .map(|segment| format!("{:?}", segment.step))
                .collect()
        };
        let mut holder = Holder {
            rect: Rect::new(0.0, 0.0, 1.0, 1.0),
            list: vec![Vec3::ZERO; 2],
            array: [Vec3::ZERO; 2],
            map: BTreeMap::from([(7, Vec3::ZERO)]),
            maybe: Some(Vec3::ZERO),
            direction: Dir3::X,
        };
        let write = |place: &Place, holder: &mut Holder, value: f32| {
            assert_eq!(place.end_type(), type_index_of(TypeId::of::<f32>()));
            // SAFETY: the place's root is a `Holder`, borrowed mutably for the walk
            let pointer = unsafe { place.walk_to_pointer_mut(&schema, PtrMut::from(holder)) }?;
            // SAFETY: the place ends at an f32
            unsafe { *pointer.deref_mut::<f32>() = value };
            Ok::<_, PlaceError>(())
        };

        // `Holder`'s layout is measured from a value, `Rect`'s overlaid: `rect.max.y` folds into one offset
        let offset_in_holder = |offset_of_field: usize, offset_in_field: usize| {
            format!("Offset({})", offset_of_field + offset_in_field)
        };
        let rect_max_y =
            place(vec![Path::Name("rect"), Path::Name("max"), Path::Name("y")]).unwrap();
        assert_eq!(
            steps(&rect_max_y),
            [offset_in_holder(offset_of!(Holder, rect), 12)]
        );
        assert_eq!(
            schema
                .type_table(holder_type)
                .unwrap()
                .layout
                .as_ref()
                .unwrap()
                .source,
            LayoutSource::Measured
        );
        write(&rect_max_y, &mut holder, 5.0).unwrap();
        assert_eq!(holder.rect.max.y, 5.0);

        // member positions come from a perfect hash: every key at its position, other keys nowhere
        for type_table in
            (0..schema.next_type_index().0).filter_map(|i| schema.type_table(TypeIndex(i)))
        {
            for (position, (key, _)) in type_table.members.iter().enumerate() {
                assert_eq!(type_table.member_position(*key), Some(position));
            }
            assert_eq!(type_table.member_position(MemberKey::Index(u32::MAX)), None);
            assert!(type_table.members.is_empty() || type_table.member_slots.is_built());
        }
        // up to the limit members are hashed, past it searched
        let limit_keys = (0..MemberSlots::MAX_HASHED_KEYS as u32).map(MemberKey::Index);
        assert!(MemberSlots::new(limit_keys).is_built());
        let many_keys = (0..MemberSlots::MAX_HASHED_KEYS as u32 + 1).map(MemberKey::Index);
        assert!(!MemberSlots::new(many_keys).is_built());

        // a list element by reflection, then back to offsets in the `Vec3`
        let list_z = place(vec![
            Path::Name("list"),
            Path::Element(ElementKey::Position(1)),
            Path::Name("z"),
        ])
        .unwrap();
        assert_eq!(
            steps(&list_z),
            [
                &offset_in_holder(offset_of!(Holder, list), 0),
                "Element(Position(1))",
                "Offset(8)"
            ]
        );
        write(&list_z, &mut holder, 6.0).unwrap();
        assert_eq!(holder.list[1].z, 6.0);

        // arrays have no `ReflectFromPtr`, so they're reached by reflection. Their elements of a type with a layout are
        // offsets, checked against the length when built
        let array_x = place(vec![
            Path::Name("array"),
            Path::Element(ElementKey::Position(1)),
            Path::Name("x"),
        ])
        .unwrap();
        assert_eq!(steps(&array_x), ["Field(2)", "Offset(12)"]);
        write(&array_x, &mut holder, 7.0).unwrap();
        assert_eq!(holder.array[1].x, 7.0);
        assert!(matches!(
            place(vec![
                Path::Name("array"),
                Path::Element(ElementKey::Position(2))
            ]),
            Err(PlaceError::OutOfBounds { position: 2, .. })
        ));

        // map entries by key; a missing key is only known when walked
        let map_y = |key: u32| {
            place(vec![
                Path::Name("map"),
                Path::Element(ElementKey::Key(Arc::new(key))),
                Path::Name("y"),
            ])
            .unwrap()
        };
        write(&map_y(7), &mut holder, 8.0).unwrap();
        assert_eq!(holder.map[&7].y, 8.0);
        assert!(matches!(
            write(&map_y(8), &mut holder, 8.0),
            Err(PlaceError::ValueMissing(_))
        ));
        assert!(matches!(
            place(vec![
                Path::Name("map"),
                Path::Element(ElementKey::Key(Arc::new(7u64)))
            ]),
            Err(PlaceError::KeyTypeDiffers(_))
        ));
        assert!(matches!(
            place(vec![
                Path::Name("list"),
                Path::Element(ElementKey::Key(Arc::new(7u32)))
            ]),
            Err(PlaceError::ElementKeyKind(_))
        ));

        // variant fields: from the tag bytes when the enum is reached by pointer
        let maybe_y = place(vec![Path::Name("maybe"), Path::Index(0), Path::Name("y")]).unwrap();
        write(&maybe_y, &mut holder, 9.0).unwrap();
        assert_eq!(holder.maybe, Some(Vec3::new(0.0, 9.0, 0.0)));
        holder.maybe = None;
        assert!(matches!(
            write(&maybe_y, &mut holder, 9.0),
            Err(PlaceError::VariantNotActive { .. })
        ));
        let option_y = place_from(
            type_index_of(TypeId::of::<Option<Vec3>>()),
            vec![Path::Index(0), Path::Name("y")],
        )
        .unwrap();
        assert_eq!(
            steps(&option_y),
            [
                // after the variants `None` and `Some`
                "VariantField { member_position: 2, by_tag: true }",
                "Offset(4)"
            ]
        );
        let mut option = Some(Vec3::ZERO);
        // SAFETY: the place's root is an `Option<Vec3>`, borrowed mutably for the walk
        let pointer =
            unsafe { option_y.walk_to_pointer_mut(&schema, PtrMut::from(&mut option)) }.unwrap();
        // SAFETY: the place ends at an f32
        unsafe { *pointer.deref_mut::<f32>() = 10.0 };
        assert_eq!(option, Some(Vec3::new(0.0, 10.0, 0.0)));
        let mut option = None::<Vec3>;
        // SAFETY: as above
        let walked = unsafe { option_y.walk_to_pointer_mut(&schema, PtrMut::from(&mut option)) };
        assert!(matches!(walked, Err(PlaceError::VariantNotActive { .. })));
        // the same field in its variant: one access, from the tag bytes
        let option_some_y = place_from(
            type_index_of(TypeId::of::<Option<Vec3>>()),
            vec![Path::Name("Some"), Path::Index(0), Path::Name("y")],
        )
        .unwrap();
        assert_eq!(
            steps(&option_some_y),
            [
                "VariantField { member_position: 3, by_tag: true }",
                "Offset(4)"
            ]
        );
        let mut option = Some(Vec3::ZERO);
        // SAFETY: as above
        let pointer =
            unsafe { option_some_y.walk_to_pointer_mut(&schema, PtrMut::from(&mut option)) }
                .unwrap();
        // SAFETY: the place ends at an f32
        unsafe { *pointer.deref_mut::<f32>() = 11.0 };
        assert_eq!(option, Some(Vec3::new(0.0, 11.0, 0.0)));
        // a niche enum: `Some` is the untagged variant, active when `None`'s tag doesn't match
        let niche_value = place_from(
            type_index_of(TypeId::of::<Option<NonZeroU32>>()),
            vec![Path::Index(0)],
        )
        .unwrap();
        let niche = Some(NonZeroU32::MIN);
        // SAFETY: the place's root is an `Option<NonZeroU32>`, borrowed for the walk; it ends at a `NonZeroU32`
        let pointer = unsafe { niche_value.walk_to_pointer(&schema, Ptr::from(&niche)) }.unwrap();
        // SAFETY: as above
        assert_eq!(unsafe { *pointer.deref::<NonZeroU32>() }, NonZeroU32::MIN);
        let niche = None::<NonZeroU32>;
        // SAFETY: as above
        let walked = unsafe { niche_value.walk_to_pointer(&schema, Ptr::from(&niche)) };
        assert!(matches!(walked, Err(PlaceError::VariantNotActive { .. })));
        // a variant alone, checked from the tag bytes
        let niche_some = place_from(
            type_index_of(TypeId::of::<Option<NonZeroU32>>()),
            vec![Path::Name("Some")],
        )
        .unwrap();
        assert!(matches!(
            niche_some.segments(),
            [Segment {
                step: Step::VariantField { by_tag: true, .. },
                ..
            }]
        ));
        // SAFETY: as above
        let walked = unsafe { niche_some.walk_to_pointer(&schema, Ptr::from(&niche)) };
        assert!(matches!(walked, Err(PlaceError::VariantNotActive { .. })));
        let niche = Some(NonZeroU32::MIN);
        // SAFETY: as above
        assert!(unsafe { niche_some.walk_to_pointer(&schema, Ptr::from(&niche)) }.is_ok());
        // `0` is a `Vec3` in `Ok`, a `Rect` in `Err`: not a bare key, only under its variant, where its type is fixed
        let result_type = type_index_of(TypeId::of::<Result<Vec3, Rect>>());
        assert!(matches!(
            place_from(result_type, vec![Path::Index(0)]),
            Err(PlaceError::NoSuchField { .. })
        ));
        let result_x = place_from(
            result_type,
            vec![Path::Name("Ok"), Path::Index(0), Path::Name("x")],
        )
        .unwrap();
        assert_eq!(result_x.end_type(), type_index_of(TypeId::of::<f32>()));
        let mut result = Ok::<Vec3, Rect>(Vec3::ZERO);
        // SAFETY: the place's root is a `Result<Vec3, Rect>`, borrowed mutably for the walk; it ends at an f32
        let pointer =
            unsafe { result_x.walk_to_pointer_mut(&schema, PtrMut::from(&mut result)) }.unwrap();
        // SAFETY: as above
        unsafe { *pointer.deref_mut::<f32>() = 3.0 };
        assert_eq!(result, Ok(Vec3::new(3.0, 0.0, 0.0)));
        let mut result = Err::<Vec3, Rect>(Rect::new(0.0, 0.0, 1.0, 1.0));
        // SAFETY: as above
        let walked = unsafe { result_x.walk_to_pointer_mut(&schema, PtrMut::from(&mut result)) };
        assert!(matches!(walked, Err(PlaceError::VariantNotActive { .. })));
        let error_value = place_from(result_type, vec![Path::Name("Err"), Path::Index(0)]).unwrap();
        assert_eq!(error_value.end_type(), type_index_of(TypeId::of::<Rect>()));
        // a place ending at a variant checks it and stays at the enum, by reflection here
        let error_variant = place_from(result_type, vec![Path::Name("Err")]).unwrap();
        assert_eq!(error_variant.end_type(), result_type);
        // SAFETY: the place's root is a `Result<Vec3, Rect>`, borrowed for the walk
        let pointer =
            unsafe { error_variant.walk_to_pointer(&schema, Ptr::from(&result)) }.unwrap();
        assert_eq!(pointer.as_ptr(), (&raw const result).cast());
        let result = Ok::<Vec3, Rect>(Vec3::ZERO);
        // SAFETY: as above
        let walked = unsafe { error_variant.walk_to_pointer(&schema, Ptr::from(&result)) };
        assert!(matches!(walked, Err(PlaceError::VariantNotActive { .. })));

        // `Dir3`'s vector is `const` in its overlay: readable, not writable, nor is anything inside it
        let direction_x = place(vec![
            Path::Name("direction"),
            Path::Index(0),
            Path::Name("x"),
        ])
        .unwrap();
        assert!(direction_x.readable() && !direction_x.writable());
        assert!(matches!(
            write(&direction_x, &mut holder, 2.0),
            Err(PlaceError::NotWritable)
        ));
        // SAFETY: the place's root is a `Holder`, borrowed for the walk
        let pointer = unsafe { direction_x.walk_to_pointer(&schema, Ptr::from(&holder)) }.unwrap();
        // SAFETY: the place ends at an f32
        assert_eq!(unsafe { *pointer.deref::<f32>() }, 1.0);

        // fields are looked up when built
        assert!(matches!(
            place(vec![Path::Name("rect"), Path::Name("list")]),
            Err(PlaceError::NoSuchField { .. })
        ));
    }
}
