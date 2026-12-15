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

use std::any::TypeId;

use bevy_reflect::{Type, TypeInfo, TypeRegistry, enums::VariantInfo};

use crate::{
    DeclaredMember, ElementAccess, FieldAccess, Member, MemberKey, ReflectMemberAccess, Schema,
    TypeIndex, TypeTable, VariantFieldAccess,
};

/// Builds the table of every type in `registry` which has none yet, then applies each type's [`ReflectMemberAccess`].
/// Returns the declarations which can't be applied: report them, a field meant to be hidden or read-only isn't.
pub fn insert_registered_types(
    schema: &mut Schema,
    registry: &TypeRegistry,
) -> Vec<MemberAccessError> {
    for registration in registry.iter() {
        type_index_from_reflection(schema, registry, registration.type_info());
    }
    let mut errors = Vec::new();
    for registration in registry.iter() {
        if let Some(member_access) = registration.data::<ReflectMemberAccess>() {
            apply_member_access(schema, registration.type_info(), member_access, &mut errors);
        }
    }
    errors
}

/// A [`ReflectMemberAccess`] declaration which can't be applied. The member keeps its access from reflection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberAccessError {
    /// The type declaring it
    pub type_name: &'static str,
    /// As declared
    pub member: DeclaredMember,
    /// Why it can't be applied
    pub reason: MemberAccessErrorReason,
}

/// See [`MemberAccessError`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberAccessErrorReason {
    /// Reflection has no such field
    NotAMember,
}

impl core::fmt::Display for MemberAccessError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "the member access declared for {:?} of `{}` can't be applied: {:?}",
            self.member, self.type_name, self.reason
        )
    }
}

fn apply_member_access(
    schema: &mut Schema,
    type_info: &TypeInfo,
    member_access: &ReflectMemberAccess,
    errors: &mut Vec<MemberAccessError>,
) {
    let Some(mut type_table) = schema
        .type_index_of(type_info.type_id())
        .and_then(|type_index| schema.type_table(type_index))
        .cloned()
    else {
        return;
    };
    for (declared_member, access) in &member_access.members {
        let key = match *declared_member {
            DeclaredMember::Named(field_name) => {
                schema.symbols().symbol_of(field_name).map(MemberKey::Name)
            }
            DeclaredMember::Indexed(field_index) => Some(MemberKey::Index(field_index)),
        };
        let member = key.and_then(|key| {
            type_table
                .members
                .iter_mut()
                .find(|(member_key, _)| *member_key == key)
                .map(|(_, member)| member)
        });
        let error = |reason| MemberAccessError {
            type_name: type_info.type_path(),
            member: *declared_member,
            reason,
        };
        match member {
            Some(Member::Field(field)) => {
                (field.readable, field.writable) = (access.readable, access.writable);
            }
            Some(Member::VariantFields(accesses)) => {
                for variant_field in accesses.iter_mut() {
                    (variant_field.readable, variant_field.writable) =
                        (access.readable, access.writable);
                }
            }
            // element access comes from reflection only, a field's access covers its elements
            Some(Member::Method(_) | Member::Element(_)) | None => {
                errors.push(error(MemberAccessErrorReason::NotAMember))
            }
        }
    }
    schema.insert_type_table(type_table);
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
    let type_index = schema.insert_type_table(TypeTable::without_members(Some(type_id), type_name));
    let members = members_of(schema, registry, type_info);
    schema.insert_type_table(TypeTable {
        members,
        ..TypeTable::without_members(Some(type_id), type_name)
    });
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
            // a stable sort, so each key's accesses stay in variant order
            variant_fields.sort_by_key(|(key, _)| *key);
            for same_key in variant_fields.chunk_by(|(key, _), (next_key, _)| key == next_key) {
                let accesses = same_key.iter().map(|(_, access)| *access).collect();
                members.push((same_key[0].0, Member::VariantFields(accesses)));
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
            schema.insert_type_table(TypeTable::without_members(Some(type_id), type_name))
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
        Circle { radius: f32 },
        Rect { width: f32, height: u32 },
        Rounded { radius: f32, width: f32 },
        Empty,
        Tagged(u64),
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
        let mut schema = Schema::default();
        let errors = insert_registered_types(&mut schema, &registry);

        // declarations reflection can't honour are reported, the rest applied
        assert_eq!(
            errors,
            [MemberAccessError {
                type_name: Outer::type_path(),
                member: DeclaredMember::Named("missing"),
                reason: MemberAccessErrorReason::NotAMember,
            }]
        );

        let name = |name: &str| MemberKey::Name(schema.symbols().symbol_of(name).unwrap());
        let type_id_of = |type_index: TypeIndex| schema.type_table(type_index).unwrap().type_id;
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
        assert_eq!(inner_table.type_id, Some(TypeId::of::<Inner>()));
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
        let Some(Member::VariantFields(height)) = shape.member(name("height")) else {
            panic!("height is a variant field")
        };
        assert_eq!(type_id_of(height[0].field_type), Some(TypeId::of::<u32>()));
        // tuple variant fields by index
        let Some(Member::VariantFields(tagged)) = shape.member(MemberKey::Index(0)) else {
            panic!("0 is a variant field")
        };
        assert_eq!((tagged[0].variant_index, tagged.len()), (4, 1));
        assert_eq!(type_id_of(tagged[0].field_type), Some(TypeId::of::<u64>()));
    }
}
