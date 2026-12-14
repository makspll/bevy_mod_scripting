//! Tables from `TypeInfo`, for any type in the `TypeRegistry`.
//!
//! - structs: [`Member::Field`] under [`MemberKey::Name`], the index resolved from the field's name here instead of on
//!   every access, no offset
//! - tuple structs, tuples: [`Member::Field`] under [`MemberKey::Index`], reachable by index only
//! - enums: [`Member::VariantFields`], by name for struct variants, by index for tuple variants
//! - lists, arrays, maps, sets, opaque types: no members (indexed by runtime keys)
//!
//! Every field's type gets a table too, so a field's type is always known: from the registry, else from the field's own
//! `TypeInfo`, else (dynamic types) a table with no members.

use std::any::TypeId;

use bevy_reflect::{TypeInfo, TypeRegistry, enums::VariantInfo};

use crate::{FieldAccess, Member, MemberKey, Schema, TypeIndex, TypeTable, VariantFieldAccess};

/// Builds the table of every type in `registry` which has none yet.
pub fn insert_registered_types(schema: &mut Schema, registry: &TypeRegistry) {
    for registration in registry.iter() {
        type_index_from_reflection(schema, registry, registration.type_info());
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

#[cfg(test)]
mod test {
    use bevy_reflect::Reflect;

    use super::*;

    #[derive(Reflect)]
    struct Inner {
        value: f32,
    }

    #[derive(Reflect)]
    struct Outer {
        name: String,
        inner: Inner,
        pair: (u8, u16),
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
        let mut schema = Schema::default();
        insert_registered_types(&mut schema, &registry);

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
