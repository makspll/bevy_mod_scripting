//! Field offsets measured from a value, for reflected structs and tuple structs with no layout yet. Run by
//! [`insert_registered_types`](super::reflection::insert_registered_types); an overlay applied later replaces them.
//!
//! A value is built through reflection, then every field's reference must lie inside the value's own bytes:
//! ```text
//! value  = ReflectDefault, else ReflectFromReflect of its fields built the same way
//!          (seeds: Entity::PLACEHOLDER, empty lists / maps / sets, an enum's first buildable variant)
//! offset = &field - &value,  kept if  &value <= &field  and  offset + size_of_val(field) <= size_of_val(value)
//! ```
//! A field behind a pointer can't pass: its allocation isn't the value's. A derived `field_at` returns `&self.field`,
//! at the same offset in every value; a hand-written `Struct` impl choosing between inline fields by value would measure
//! wrongly, so impls are trusted to be structural.
//!
//! Runs the types' `Default` impls once. A panic in one leaves the type unmeasured (with `panic = "abort"`, aborts).
//! The layout is [`LayoutSource::Measured`]: Rust's, not for C.

use std::{
    any::{Any, TypeId},
    panic::{AssertUnwindSafe, catch_unwind},
};

use bevy_ecs::entity::Entity;
use bevy_reflect::{
    PartialReflect, Reflect, ReflectFromReflect, ReflectRef, TypeInfo, TypeRegistry,
    array::DynamicArray,
    enums::{DynamicEnum, DynamicVariant, VariantInfo},
    list::DynamicList,
    map::DynamicMap,
    set::DynamicSet,
    std_traits::ReflectDefault,
    structs::DynamicStruct,
    tuple::DynamicTuple,
    tuple_struct::DynamicTupleStruct,
};

use crate::{LayoutSource, Member, Schema, TypeLayout, TypeTable};

/// Measures the field offsets and [`TypeLayout`] of every registered struct and tuple struct whose table has fields and
/// no layout, and that a value can be built for.
pub(crate) fn insert_measured_layouts(schema: &mut Schema, registry: &TypeRegistry) {
    for registration in registry.iter() {
        if !matches!(
            registration.type_info(),
            TypeInfo::Struct(_) | TypeInfo::TupleStruct(_)
        ) {
            continue;
        }
        // final tables were measured when they were built
        let Some(type_table) = schema
            .type_index_of(registration.type_id())
            .and_then(|type_index| schema.pending_table_mut(type_index))
        else {
            continue;
        };
        let has_fields = type_table
            .members
            .iter()
            .any(|(_, member)| matches!(member, Member::Field(_)));
        if type_table.layout.is_some() || !has_fields {
            continue;
        }
        let Some(value) = build_value(registry, registration.type_id()) else {
            continue;
        };
        if let Some(measured_table) =
            measured_type_table(type_table, &*value, registration.type_id())
        {
            *type_table = measured_table;
        }
    }
}

/// `type_table` with every field's offset in `value`, `None` unless `value` is of the concrete type `type_id` and
/// every field lies inside it.
fn measured_type_table(
    type_table: &TypeTable,
    value: &dyn Reflect,
    type_id: TypeId,
) -> Option<TypeTable> {
    // upcast: the value's own type, not a stand-in's
    if <dyn Any>::type_id(value as &dyn Any) != type_id {
        return None;
    }
    let value_start = value as *const dyn Reflect as *const u8 as usize;
    let size_of_value = size_of_val(value);
    let mut measured_table = type_table.clone();
    for (_, member) in measured_table.members.iter_mut() {
        let Member::Field(field) = member else {
            continue;
        };
        let field_value = match value.reflect_ref() {
            ReflectRef::Struct(struct_value) => struct_value.field_at(field.field_index as usize),
            ReflectRef::TupleStruct(tuple_struct_value) => {
                tuple_struct_value.field(field.field_index as usize)
            }
            _ => None,
        }?;
        let field_start = field_value as *const dyn PartialReflect as *const u8 as usize;
        let offset_in_type = field_start.checked_sub(value_start)?;
        if offset_in_type + size_of_val(field_value) > size_of_value {
            return None;
        }
        field.offset_in_type = Some(u32::try_from(offset_in_type).ok()?);
    }
    measured_table.layout = Some(TypeLayout {
        size_of_type: u32::try_from(size_of_value).ok()?,
        align_of_type: u32::try_from(align_of_val(value)).ok()?,
        drop_in_place: None,
        variant_tags: Box::default(),
        source: LayoutSource::Measured,
    });
    Some(measured_table)
}

/// A value of the concrete type `type_id`: its `ReflectDefault`, else its `ReflectFromReflect` of a dynamic stand-in.
fn build_value(registry: &TypeRegistry, type_id: TypeId) -> Option<Box<dyn Reflect>> {
    let registration = registry.get(type_id)?;
    if let Some(reflect_default) = registration.data::<ReflectDefault>() {
        return catch_unwind(AssertUnwindSafe(|| reflect_default.default())).ok();
    }
    let from_reflect = registration.data::<ReflectFromReflect>()?;
    let dynamic_value =
        build_dynamic_value(registry, registration.type_info(), &mut vec![type_id])?;
    catch_unwind(AssertUnwindSafe(|| {
        from_reflect.from_reflect(&*dynamic_value)
    }))
    .ok()
    .flatten()
}

/// A value for a field of type `type_id`, which the parent's `FromReflect` converts: the type's own default or seed,
/// else a dynamic stand-in, so fields need no `ReflectFromReflect` of their own (`[T; N]` and tuples register none).
/// `building` holds the types being built, so a type containing itself stops.
fn build_field_value(
    registry: &TypeRegistry,
    type_id: TypeId,
    building: &mut Vec<TypeId>,
) -> Option<Box<dyn PartialReflect>> {
    let registration = registry.get(type_id)?;
    if let Some(reflect_default) = registration.data::<ReflectDefault>() {
        return catch_unwind(AssertUnwindSafe(|| reflect_default.default()))
            .ok()
            .map(|value| value.into_partial_reflect());
    }
    if type_id == TypeId::of::<Entity>() {
        return Some(Box::new(Entity::PLACEHOLDER));
    }
    if building.contains(&type_id) {
        return None;
    }
    building.push(type_id);
    let dynamic_value = build_dynamic_value(registry, registration.type_info(), building);
    building.pop();
    dynamic_value
}

/// A dynamic stand-in for a value of `type_info`, its fields built by [`build_field_value`]; containers empty.
fn build_dynamic_value(
    registry: &TypeRegistry,
    type_info: &TypeInfo,
    building: &mut Vec<TypeId>,
) -> Option<Box<dyn PartialReflect>> {
    let mut build_field = |type_id: TypeId| build_field_value(registry, type_id, building);
    Some(match type_info {
        TypeInfo::Struct(struct_info) => {
            let mut dynamic_struct = DynamicStruct::default();
            for field in struct_info.iter() {
                dynamic_struct.insert_boxed(field.name(), build_field(field.type_id())?);
            }
            Box::new(dynamic_struct)
        }
        TypeInfo::TupleStruct(tuple_struct_info) => {
            let mut dynamic_tuple_struct = DynamicTupleStruct::default();
            for field in tuple_struct_info.iter() {
                dynamic_tuple_struct.insert_boxed(build_field(field.type_id())?);
            }
            Box::new(dynamic_tuple_struct)
        }
        TypeInfo::Tuple(tuple_info) => {
            let mut dynamic_tuple = DynamicTuple::default();
            for field in tuple_info.iter() {
                dynamic_tuple.insert_boxed(build_field(field.type_id())?);
            }
            Box::new(dynamic_tuple)
        }
        TypeInfo::Array(array_info) => Box::new(DynamicArray::new(
            (0..array_info.capacity())
                .map(|_| build_field(array_info.item_ty().id()))
                .collect::<Option<Box<[_]>>>()?,
        )),
        TypeInfo::Enum(enum_info) => {
            // the first variant whose fields can all be built
            let dynamic_enum = enum_info.iter().find_map(|variant| {
                let dynamic_variant = match variant {
                    VariantInfo::Unit(_) => DynamicVariant::Unit,
                    VariantInfo::Tuple(tuple_variant) => {
                        let mut fields = DynamicTuple::default();
                        for field in tuple_variant.iter() {
                            fields.insert_boxed(build_field(field.type_id())?);
                        }
                        DynamicVariant::Tuple(fields)
                    }
                    VariantInfo::Struct(struct_variant) => {
                        let mut fields = DynamicStruct::default();
                        for field in struct_variant.iter() {
                            fields.insert_boxed(field.name(), build_field(field.type_id())?);
                        }
                        DynamicVariant::Struct(fields)
                    }
                };
                Some(DynamicEnum::new(variant.name(), dynamic_variant))
            })?;
            Box::new(dynamic_enum)
        }
        TypeInfo::List(_) => Box::new(DynamicList::default()),
        TypeInfo::Map(_) => Box::new(DynamicMap::default()),
        TypeInfo::Set(_) => Box::new(DynamicSet::default()),
        TypeInfo::Opaque(_) => return None,
    })
}
