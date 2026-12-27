//! Tables from `TypeInfo`, for any type in the `TypeRegistry`.
//!
//! - structs: [`Member::Field`] under [`MemberKey::Name`], the index resolved from the field's name here instead of on
//!   every access, no offset
//! - tuple structs, tuples: [`Member::Field`] under [`MemberKey::Index`], reachable by index only
//! - enums: [`Member::VariantFields`], by name for struct variants, by index for tuple variants
//! - lists, arrays, maps, sets: one [`Member::Element`] under [`MemberKey::Element`], their element (and key) types.
//!   Set elements are not writable
//! - opaque types: no members
//!
//! Every member is readable and writable unless said otherwise, or declared otherwise by the type's
//! [`ReflectMemberAccess`].
//!
//! Every field's type gets a table too, so a field's type is always known: from the registry, else from the field's own
//! `TypeInfo`, else (dynamic types) a table with no members.
//!
//! Types with a `ReflectFromPtr` built for them are [`Backing::Rust`], reachable by pointer; the others
//! [`Backing::ReflectionOnly`]. Structs a value can be built for get offsets [`measured`](super::measured) from it.

use std::any::TypeId;

use bevy_asset::ReflectAsset;
use bevy_ecs::{
    reflect::{ReflectBundle, ReflectComponent},
    world::World,
};
use bevy_reflect::{
    ReflectFromPtr, ReflectFromReflect, Type, TypeInfo, TypeRegistry,
    enums::{DynamicEnum, DynamicVariant, VariantInfo},
};

use super::layouts::OverlayMismatchReason;
use crate::{
    Backing, ComponentKind, DeclaredMember, ElementAccess, FieldAccess, Member, MemberKey,
    ReflectMemberAccess, Schema, SchemaError, TypeIndex, TypeTable, UnitValue, VariantFieldAccess,
};

/// Builds the table of every type in `registry` which has none yet: from reflection, with offsets
/// [`measured`](super::measured), each type's [`ReflectMemberAccess`] and its [overlay](super::layouts), then adds them
/// all, pending: methods are added next, then [`Schema::finalize_tables`]. Components and resources are registered in `world`, their ids kept in their tables. Returns what can't
/// be applied as registered: report it, a field meant to be hidden or read-only isn't, a type meant to be reached by
/// pointer isn't.
pub fn insert_registered_types(
    schema: &mut Schema,
    registry: &TypeRegistry,
    world: &mut World,
) -> Vec<ReflectionError> {
    for registration in registry.iter() {
        type_index_from_reflection(schema, registry, registration.type_info());
    }
    super::measured::insert_measured_layouts(schema, registry);
    let mut errors = Vec::new();
    for registration in registry.iter() {
        if registration
            .data::<ReflectFromPtr>()
            .is_some_and(|reflect_from_ptr| reflect_from_ptr.type_id() != registration.type_id())
        {
            errors.push(ReflectionError {
                type_name: registration.type_info().type_path(),
                reason: ReflectionErrorReason::ReflectFromPtrDisagrees,
            });
        }
        if let Some(member_access) = registration.data::<ReflectMemberAccess>() {
            apply_member_access(schema, registration.type_info(), member_access, &mut errors);
        }
        // resources reflect as components too
        if let Some(reflect_component) = registration.data::<ReflectComponent>()
            && let Some(table) = schema
                .type_index_of(registration.type_id())
                .and_then(|type_index| schema.pending_table_mut(type_index))
        {
            reflect_component.register_component(world);
            table.component = ComponentKind::registered(world.components(), registration.type_id());
        }
        if registration.contains::<ReflectBundle>()
            && let Some(table) = schema
                .type_index_of(registration.type_id())
                .and_then(|type_index| schema.pending_table_mut(type_index))
        {
            table.is_bundle = true;
        }
        // `Assets<T>` isn't reflected: its id is kept on the asset's table, if `init_asset` added it already
        if let Some(reflect_asset) = registration.data::<ReflectAsset>()
            && let Some(table) = schema
                .type_index_of(registration.type_id())
                .and_then(|type_index| schema.pending_table_mut(type_index))
        {
            table.assets_component_id = world
                .components()
                .get_id(reflect_asset.assets_resource_type_id());
        }
    }
    super::layouts::insert_overlay_layouts(schema, registry, &mut errors);
    drop_offsets_to_reflection_only_types(schema);
    errors
}

/// Drops the offsets of fields whose type is [`Backing::ReflectionOnly`]: they lead to a pointer nothing can turn back
/// into reflection, i.e. to step into a tuple. [`Place`](crate::Place)s step into fields without one by reflection.
fn drop_offsets_to_reflection_only_types(schema: &mut Schema) {
    let table_count = schema.next_type_index().0;
    let reflection_only: Vec<bool> = (0..table_count)
        .filter_map(|index| schema.type_table(TypeIndex(index)))
        .map(|table| matches!(table.backing, Backing::ReflectionOnly { .. }))
        .collect();
    for index in 0..table_count {
        // reflection has to start at the type holding the field
        let Some(type_table) = schema
            .pending_table_mut(TypeIndex(index))
            .filter(|table| matches!(table.backing, Backing::Rust { .. }))
        else {
            continue;
        };
        for (_, member) in type_table.members.iter_mut() {
            match member {
                Member::Field(field) if reflection_only[field.field_type.0 as usize] => {
                    field.offset_in_type = None;
                }
                Member::VariantFields(accesses) => {
                    for access in accesses.iter_mut() {
                        if reflection_only[access.field_type.0 as usize] {
                            access.offset_in_type = None;
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

/// Type data of a registered type which can't be applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReflectionError {
    /// The registered type
    pub type_name: &'static str,
    /// What can't be applied
    pub reason: ReflectionErrorReason,
}

/// See [`ReflectionError`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReflectionErrorReason {
    /// The type's overlay doesn't match its reflection, so it isn't applied: the type keeps reflection only, no
    /// offsets. A native type reached by reflection is a silent slowdown
    OverlayMismatch(OverlayMismatchReason),
    /// A [`ReflectMemberAccess`] declaration names no field of the type. The member keeps its access from reflection
    NotAField(DeclaredMember),
    /// The type's `ReflectFromPtr` was built for another type, so its cast isn't used: the type is
    /// [`Backing::ReflectionOnly`]
    ReflectFromPtrDisagrees,
}

impl core::fmt::Display for ReflectionError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "the type data of `{}` can't be applied: {:?}",
            self.type_name, self.reason
        )
    }
}

fn apply_member_access(
    schema: &mut Schema,
    type_info: &TypeInfo,
    member_access: &ReflectMemberAccess,
    errors: &mut Vec<ReflectionError>,
) {
    let Some(type_index) = schema.type_index_of(type_info.type_id()) else {
        return;
    };
    for (declared_member, access) in &member_access.members {
        let key = match *declared_member {
            DeclaredMember::Named(field_name) => {
                schema.symbols().symbol_of(field_name).map(MemberKey::Name)
            }
            DeclaredMember::Indexed(field_index) => Some(MemberKey::Index(field_index)),
        };
        // final tables had theirs applied when they were built
        let Some(type_table) = schema.pending_table_mut(type_index) else {
            return;
        };
        // a variant field is under its bare key and under its variant's
        let mut applied = false;
        for (member_key, member) in type_table.members.iter_mut() {
            if Some(member_key.without_variant()) != key {
                continue;
            }
            match member {
                Member::Field(field) => {
                    (field.readable, field.writable) = (access.readable, access.writable);
                    applied = true;
                }
                Member::VariantFields(accesses) => {
                    for variant_field in accesses.iter_mut() {
                        (variant_field.readable, variant_field.writable) =
                            (access.readable, access.writable);
                    }
                    applied = true;
                }
                // element access comes from reflection only, a field's access covers its elements
                Member::Variant { .. }
                | Member::Method(_)
                | Member::Shared(_)
                | Member::Element(_) => {}
            }
        }
        if !applied {
            errors.push(ReflectionError {
                type_name: type_info.type_path(),
                reason: ReflectionErrorReason::NotAField(*declared_member),
            });
        }
    }
}

/// The index of the type `type_info` describes, building its table, and those of its fields' types, if it has none.
pub fn type_index_from_reflection(
    schema: &mut Schema,
    registry: &TypeRegistry,
    type_info: &'static TypeInfo,
) -> TypeIndex {
    let type_id = type_info.type_id();
    if let Some(type_index) = schema.type_index_of(type_id) {
        return type_index;
    }
    let type_name = schema.symbols_mut().intern(type_info.type_path());
    // inserted before its members are built, so a type reached again through its own fields finds it
    let backing = match registry
        .get_type_data::<ReflectFromPtr>(type_id)
        .filter(|reflect_from_ptr| reflect_from_ptr.type_id() == type_id)
    {
        Some(reflect_from_ptr) => Backing::Rust {
            type_id,
            reflect_from_ptr: reflect_from_ptr.raw_pointer_cast(),
        },
        // disagreeing ones are reported by `insert_registered_types`
        None => Backing::ReflectionOnly { type_id },
    };
    let type_index =
        match schema.insert_pending_table(TypeTable::without_members(backing, type_name)) {
            Ok(type_index) | Err(SchemaError::TypeHasTable(type_index)) => type_index,
        };
    let members = members_of(schema, registry, type_info);
    if let Some(type_table) = schema.pending_table_mut(type_index) {
        type_table.members = members;
    }
    type_index
}

fn members_of(
    schema: &mut Schema,
    registry: &TypeRegistry,
    type_info: &'static TypeInfo,
) -> Box<[(MemberKey, Member)]> {
    let mut members: Vec<(MemberKey, Member)> = Vec::new();
    match type_info {
        TypeInfo::Struct(struct_info) => {
            for (field_index, field) in struct_info.iter().enumerate() {
                let field_type = field_type_index(
                    schema,
                    registry,
                    field.type_id(),
                    field.type_info(),
                    field.type_path(),
                );
                let key = MemberKey::Name(schema.symbols_mut().intern(field.name()));
                members.push((key, Member::Field(field_access(field_index, field_type))));
            }
        }
        TypeInfo::TupleStruct(tuple_struct_info) => {
            for (field_index, field) in tuple_struct_info.iter().enumerate() {
                let field_type = field_type_index(
                    schema,
                    registry,
                    field.type_id(),
                    field.type_info(),
                    field.type_path(),
                );
                let key = MemberKey::Index(field_index as u32);
                members.push((key, Member::Field(field_access(field_index, field_type))));
            }
        }
        TypeInfo::Tuple(tuple_info) => {
            for (field_index, field) in tuple_info.iter().enumerate() {
                let field_type = field_type_index(
                    schema,
                    registry,
                    field.type_id(),
                    field.type_info(),
                    field.type_path(),
                );
                let key = MemberKey::Index(field_index as u32);
                members.push((key, Member::Field(field_access(field_index, field_type))));
            }
        }
        TypeInfo::Enum(enum_info) => {
            let mut variant_fields: Vec<(MemberKey, VariantFieldAccess)> = Vec::new();
            for (variant_index, variant) in enum_info.iter().enumerate() {
                match variant {
                    VariantInfo::Struct(struct_variant) => {
                        for (field_index, field) in struct_variant.iter().enumerate() {
                            let field_type = field_type_index(
                                schema,
                                registry,
                                field.type_id(),
                                field.type_info(),
                                field.type_path(),
                            );
                            let key = MemberKey::Name(schema.symbols_mut().intern(field.name()));
                            variant_fields.push((
                                key,
                                variant_field_access(variant_index, field_index, field_type),
                            ));
                        }
                    }
                    VariantInfo::Tuple(tuple_variant) => {
                        for (field_index, field) in tuple_variant.iter().enumerate() {
                            let field_type = field_type_index(
                                schema,
                                registry,
                                field.type_id(),
                                field.type_info(),
                                field.type_path(),
                            );
                            variant_fields.push((
                                MemberKey::Index(field_index as u32),
                                variant_field_access(variant_index, field_index, field_type),
                            ));
                        }
                    }
                    VariantInfo::Unit(_) => {}
                }
            }
            // variants by name, shadowing fields of the same name
            let mut variant_names = Vec::new();
            for (variant_index, variant) in enum_info.iter().enumerate() {
                let name = schema.symbols_mut().intern(variant.name());
                variant_names.push(MemberKey::Name(name));
                let unit = match variant {
                    VariantInfo::Unit(_) => {
                        unit_value(registry, type_info, variant_index, variant.name())
                    }
                    _ => None,
                };
                members.push((
                    MemberKey::Name(name),
                    Member::Variant {
                        variant_index: variant_index as u32,
                        unit,
                    },
                ));
            }
            // a stable sort, so each key's accesses stay in variant order
            variant_fields.sort_by_key(|(key, _)| *key);
            for same_key in variant_fields.chunk_by(|(key, _), (next_key, _)| key == next_key) {
                let key = same_key[0].0;
                // every field within its variant (`shape.Rect.width`)
                for (_, access) in same_key {
                    if let Some(key_in_variant) = key.in_variant(access.variant_index) {
                        members.push((key_in_variant, Member::VariantFields(Box::new([*access]))));
                    }
                }
                // and bare (`shape.width`) when every variant holding it agrees on its type: a place's types never
                // depend on the active variant
                let field_type = same_key[0].1.field_type;
                if !variant_names.contains(&key)
                    && same_key
                        .iter()
                        .all(|(_, access)| access.field_type == field_type)
                {
                    let accesses = same_key.iter().map(|(_, access)| *access).collect();
                    members.push((key, Member::VariantFields(accesses)));
                }
            }
        }
        TypeInfo::List(list_info) => {
            let element_type =
                element_type_index(schema, registry, list_info.item_ty(), list_info.item_info());
            members.push((
                MemberKey::Element,
                Member::Element(ElementAccess {
                    key_type: None,
                    element_type,
                    array_length: None,
                    readable: true,
                    writable: true,
                }),
            ));
        }
        TypeInfo::Array(array_info) => {
            let element_type = element_type_index(
                schema,
                registry,
                array_info.item_ty(),
                array_info.item_info(),
            );
            members.push((
                MemberKey::Element,
                Member::Element(ElementAccess {
                    key_type: None,
                    element_type,
                    array_length: Some(array_info.capacity() as u32),
                    readable: true,
                    writable: true,
                }),
            ));
        }
        TypeInfo::Map(map_info) => {
            let key_type =
                element_type_index(schema, registry, map_info.key_ty(), map_info.key_info());
            let element_type =
                element_type_index(schema, registry, map_info.value_ty(), map_info.value_info());
            members.push((
                MemberKey::Element,
                Member::Element(ElementAccess {
                    key_type: Some(key_type),
                    element_type,
                    array_length: None,
                    readable: true,
                    writable: true,
                }),
            ));
        }
        TypeInfo::Set(set_info) => {
            // `SetInfo` has no element `TypeInfo`, the registry's is used when there is one
            let element_type = element_type_index(schema, registry, set_info.value_ty(), None);
            members.push((
                MemberKey::Element,
                Member::Element(ElementAccess {
                    key_type: Some(element_type),
                    element_type,
                    array_length: None,
                    readable: true,
                    // bevy_reflect's `Set` has no `get_mut`: an element changed in place would break its hash or order
                    writable: false,
                }),
            ));
        }
        _ => {}
    }
    members.sort_by_key(|(key, _)| *key);
    members.into()
}

/// The value of a unit variant, built through the enum's `ReflectFromReflect`, once per table.
fn unit_value(
    registry: &TypeRegistry,
    type_info: &'static TypeInfo,
    variant_index: usize,
    name: &str,
) -> Option<UnitValue> {
    let from_reflect = registry.get_type_data::<ReflectFromReflect>(type_info.type_id())?;
    let mut unit = DynamicEnum::new_with_index(variant_index, name, DynamicVariant::Unit);
    unit.set_represented_type(Some(type_info));
    let value = from_reflect.from_reflect(&unit)?;
    Some(UnitValue(value.into()))
}

fn field_access(field_index: usize, field_type: TypeIndex) -> FieldAccess {
    FieldAccess {
        field_index: field_index as u32,
        field_type,
        offset_in_type: None,
        readable: true,
        writable: true,
    }
}

fn variant_field_access(
    variant_index: usize,
    field_index: usize,
    field_type: TypeIndex,
) -> VariantFieldAccess {
    VariantFieldAccess {
        variant_index: variant_index as u32,
        field_index: field_index as u32,
        field_type,
        offset_in_type: None,
        readable: true,
        writable: true,
    }
}

/// The index of a field's type: registered types by their registration, others by the field's own type info, types
/// without any (dynamic types) get a table with no members.
fn field_type_index(
    schema: &mut Schema,
    registry: &TypeRegistry,
    type_id: TypeId,
    field_type_info: Option<&'static TypeInfo>,
    type_path: &'static str,
) -> TypeIndex {
    if let Some(type_index) = schema.type_index_of(type_id) {
        return type_index;
    }
    match registry.get_type_info(type_id).or(field_type_info) {
        Some(type_info) => type_index_from_reflection(schema, registry, type_info),
        None => {
            let type_name = schema.symbols_mut().intern(type_path);
            match schema.insert_pending_table(TypeTable::without_members(
                Backing::ReflectionOnly { type_id },
                type_name,
            )) {
                Ok(type_index) | Err(SchemaError::TypeHasTable(type_index)) => type_index,
            }
        }
    }
}

/// [`field_type_index`] of a container's element or key type.
fn element_type_index(
    schema: &mut Schema,
    registry: &TypeRegistry,
    element_type: Type,
    element_type_info: Option<&'static TypeInfo>,
) -> TypeIndex {
    field_type_index(
        schema,
        registry,
        element_type.id(),
        element_type_info,
        element_type.path(),
    )
}

#[cfg(test)]
mod test {
    use bevy_reflect::{Reflect, TypePath};

    use super::*;
    use bevy_reflect::CreateTypeData;

    use crate::MemberAccess;

    #[derive(Reflect)]
    struct Inner {
        value: f32,
    }

    #[derive(Reflect)]
    struct Outer {
        name: String,
        inner: Inner,
        pair: (u8, u16),
        list: Vec<Inner>,
        array: [u8; 4],
        map: std::collections::BTreeMap<u32, Inner>,
        set: std::collections::HashSet<u32>,
    }

    #[derive(Reflect)]
    enum Shape {
        Circle {
            radius: f32,
        },
        Rect {
            width: f32,
            height: u32,
        },
        Rounded {
            radius: f32,
            width: f32,
            height: f32,
        },
        Empty,
        Tagged(u64),
        // shadows the field `radius`
        #[expect(non_camel_case_types)]
        radius,
    }

    #[test]
    fn registered_types_get_tables_with_their_fields() {
        let mut registry = TypeRegistry::new();
        registry.register::<Outer>();
        registry.register::<Shape>();
        let mut declare = |type_id: TypeId, member_access: ReflectMemberAccess| {
            registry.get_mut(type_id).unwrap().insert(member_access);
        };
        declare(
            TypeId::of::<Outer>(),
            ReflectMemberAccess::default()
                .field_named("name", MemberAccess::HIDDEN)
                .field_named("missing", MemberAccess::READ_ONLY),
        );
        declare(
            TypeId::of::<Shape>(),
            ReflectMemberAccess::default().field_named("width", MemberAccess::READ_ONLY),
        );
        // another type's cast, which must never be used on a `Shape`
        registry.get_mut(TypeId::of::<Shape>()).unwrap().insert(
            <ReflectFromPtr as CreateTypeData<Outer>>::create_type_data(()),
        );
        let mut schema = Schema::default();
        let mut errors = insert_registered_types(&mut schema, &registry, &mut World::new());

        // type data reflection can't honour is reported, the rest applied
        errors.sort_by_key(|error| error.type_name);
        assert_eq!(
            errors,
            [
                ReflectionError {
                    type_name: Outer::type_path(),
                    reason: ReflectionErrorReason::NotAField(DeclaredMember::Named("missing")),
                },
                ReflectionError {
                    type_name: Shape::type_path(),
                    reason: ReflectionErrorReason::ReflectFromPtrDisagrees,
                },
            ]
        );
        // tables are final: registering again adds none, and a type with a table can't get another
        let table_count = schema.next_type_index();
        insert_registered_types(&mut schema, &registry, &mut World::new());
        assert_eq!(schema.next_type_index(), table_count);
        let outer_index = schema.type_index_of(TypeId::of::<Outer>()).unwrap();
        let outer_copy = schema.type_table(outer_index).unwrap().clone();
        assert_eq!(
            schema.insert_type_table(outer_copy),
            Err(SchemaError::TypeHasTable(outer_index))
        );

        let name = |name: &str| MemberKey::Name(schema.symbols().symbol_of(name).unwrap());
        let type_id_of = |type_index: TypeIndex| schema.type_table(type_index).unwrap().type_id();
        // reachable by pointer only with a `ReflectFromPtr` built for the type: bevy_reflect registers none for tuples
        let reachable_by_pointer = |type_id: TypeId| {
            let type_index = schema.type_index_of(type_id).unwrap();
            matches!(
                schema.type_table(type_index).unwrap().backing,
                Backing::Rust { .. }
            )
        };
        assert!(reachable_by_pointer(TypeId::of::<Outer>()));
        assert!(!reachable_by_pointer(TypeId::of::<(u8, u16)>()));
        assert!(!reachable_by_pointer(TypeId::of::<Shape>()));
        let table_of = |type_id: TypeId| {
            schema
                .type_table(schema.type_index_of(type_id).unwrap())
                .unwrap()
        };

        // struct fields by name, their types have tables too
        let outer = table_of(TypeId::of::<Outer>());
        let Some(Member::Field(inner)) = outer.member(name("inner")) else {
            panic!("inner is a field")
        };
        assert_eq!(inner.field_index, 1);
        let inner_table = schema.type_table(inner.field_type).unwrap();
        assert_eq!(inner_table.type_id(), Some(TypeId::of::<Inner>()));
        let Some(Member::Field(value)) = inner_table.member(name("value")) else {
            panic!("value is a field")
        };
        assert_eq!(type_id_of(value.field_type), Some(TypeId::of::<f32>()));
        assert!(value.readable && value.writable);
        let Some(Member::Field(hidden)) = outer.member(name("name")) else {
            panic!("name is a field")
        };
        assert!(!hidden.readable && !hidden.writable);
        assert_eq!(outer.member(name("width")), None);
        assert_eq!(outer.member(MemberKey::Index(0)), None);

        // tuple fields by index only
        let Some(Member::Field(pair)) = outer.member(name("pair")) else {
            panic!("pair is a field")
        };
        let pair_table = schema.type_table(pair.field_type).unwrap();
        let Some(Member::Field(second)) = pair_table.member(MemberKey::Index(1)) else {
            panic!("1 is a field")
        };
        assert_eq!(type_id_of(second.field_type), Some(TypeId::of::<u16>()));
        assert_eq!(pair_table.members.len(), 2);

        // containers: one element member, with the element (and key) types, an array's length, and whether it's writable
        let element_of = |field_name: &str| {
            let Some(Member::Field(field)) = outer.member(name(field_name)) else {
                panic!("{field_name} is a field")
            };
            match schema
                .type_table(field.field_type)
                .unwrap()
                .member(MemberKey::Element)
            {
                Some(Member::Element(element)) => (
                    element.key_type.and_then(type_id_of),
                    type_id_of(element.element_type),
                    element.array_length,
                    element.writable,
                ),
                _ => panic!("{field_name} has elements"),
            }
        };
        let inner_id = Some(TypeId::of::<Inner>());
        let u32_id = Some(TypeId::of::<u32>());
        assert_eq!(element_of("list"), (None, inner_id, None, true));
        assert_eq!(
            element_of("array"),
            (None, Some(TypeId::of::<u8>()), Some(4), true)
        );
        assert_eq!(element_of("map"), (u32_id, inner_id, None, true));
        assert_eq!(element_of("set"), (u32_id, u32_id, None, false));

        // a name shared by variants: one access per variant, in variant order
        let shape = table_of(TypeId::of::<Shape>());
        let Some(Member::VariantFields(width)) = shape.member(name("width")) else {
            panic!("width is a variant field")
        };
        let variant_and_field: Vec<_> = width
            .iter()
            .map(|access| (access.variant_index, access.field_index))
            .collect();
        assert_eq!(variant_and_field, [(1, 0), (2, 1)]);
        // declared once, for every variant having it
        assert!(
            width
                .iter()
                .all(|access| access.readable && !access.writable)
        );
        // and under each variant's key, with the declared access
        let variant_index = |variant_name: &str| match shape.member(name(variant_name)) {
            Some(Member::Variant { variant_index, .. }) => *variant_index,
            _ => panic!("{variant_name} is a variant"),
        };
        let field_in = |variant_name: &str, field_name: &str| {
            let key = name(field_name).in_variant(variant_index(variant_name))?;
            match shape.member(key) {
                Some(Member::VariantFields(accesses)) if accesses.len() == 1 => Some(accesses[0]),
                _ => None,
            }
        };
        let rounded_width = field_in("Rounded", "width").unwrap();
        assert_eq!(
            (rounded_width.readable, rounded_width.writable),
            (true, false)
        );
        assert_eq!(field_in("Circle", "width"), None);
        // a u32 in `Rect`, an f32 in `Rounded`: only under its variant
        assert_eq!(shape.member(name("height")), None);
        let height = field_in("Rect", "height").unwrap();
        assert_eq!(type_id_of(height.field_type), Some(TypeId::of::<u32>()));
        // variants by name, over fields of that name
        assert_eq!(variant_index("Rect"), 1);
        assert_eq!(variant_index("radius"), 5);
        // tuple variant fields by index
        let Some(Member::VariantFields(tagged)) = shape.member(MemberKey::Index(0)) else {
            panic!("0 is a variant field")
        };
        assert_eq!((tagged[0].variant_index, tagged.len()), (4, 1));
        assert_eq!(type_id_of(tagged[0].field_type), Some(TypeId::of::<u64>()));
    }
}
