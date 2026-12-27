//! Offsets for types whose layout is known at compile time: `offset_of!` from the bindings codegen, and the
//! `bevy_mod_scripting_ffi` overlays.
//!
//! Adds [`FieldAccess::offset_in_type`](crate::FieldAccess::offset_in_type) and the [`TypeLayout`] to the type's
//! [`reflection`](super::reflection) table; the field indices stay, for reflected values of the type. Fields `const` in
//! C (`Dir3`'s vector, `NonZero*` values) are made not [`writable`](crate::FieldAccess::writable). A
//! [`ReflectMemberAccess`] declaration for an overlaid field must agree with the overlay, since C and LuaJIT reach the
//! field through the overlay whatever is declared.
//!
//! Enum fields get offsets and variant tags from the overlays only: `offset_of!` can't name enum fields on stable, and
//! the tag encoding (width, niches) is what the overlays probe. Enums the overlays can't describe (e.g. niches with
//! several data variants) keep reflection.
//!
//! Overlays are found through [`ReflectOverlayLayout`] type data, and applied by
//! [`insert_registered_types`](super::reflection::insert_registered_types) before its tables are final. An overlay that
//! doesn't match its type's reflection is returned as [`ReflectionErrorReason::OverlayMismatch`], never applied in
//! part:
//! ```text
//! register_overlays(&mut registry);                           // the ffi crate's own overlays, with their types
//! registry.register_type_data::<MyType, ReflectOverlayLayout>(); // overlays made elsewhere
//! for error in reflection::insert_registered_types(&mut schema, &registry, world) { error!("{error}") }
//! ```

use bevy_mod_scripting_ffi::{
    OverlayEntry, ReflectOverlayLayout,
    layout::{FieldKind, Layout, OverlayLayout},
};
use bevy_reflect::{TypeInfo, TypeRegistry, enums::VariantInfo};

use super::reflection::{ReflectionError, ReflectionErrorReason};
use crate::{
    DeclaredMember, LayoutSource, Member, MemberAccess, MemberKey, ReflectMemberAccess, Schema,
    SymbolInterner, TypeLayout, TypeTable,
};

/// Why an overlay disagrees with its type's reflection: see [`ReflectionErrorReason::OverlayMismatch`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OverlayMismatchReason {
    /// The type has no table: it wasn't registered when the [`reflection`](super::reflection) source ran
    NotInSchema,
    /// The overlay is a struct and reflection an enum (or a list, map, ..), or the reverse
    KindDiffers,
    /// A reflected variant the overlay doesn't declare
    VariantNotInOverlay {
        /// As reflected
        variant: &'static str,
    },
    /// A reflected field the overlay doesn't declare as a checked field: by name, or `_N` for tuple field `N`. An
    /// `#[opaque]` field only stands for `_N`, since its other names aren't checked against the real type
    FieldNotInOverlay {
        /// The field's name, or its index
        field: String,
    },
    /// The overlay declares another number of tuple fields than reflection has, e.g. a `#[reflect(ignore)]` field:
    /// reflection renumbers the rest, so `_N` can't be matched to them
    TupleFieldCountDiffers {
        /// The variant, for enums
        variant: Option<&'static str>,
        /// In the overlay
        declared: usize,
        /// In reflection
        reflected: usize,
    },
    /// A field's [`ReflectMemberAccess`] declaration differs from its access through the overlay, which C and LuaJIT
    /// use whatever is declared
    AccessDiffers {
        /// The field's name, or its index
        field: String,
        /// By [`ReflectMemberAccess`]
        declared: MemberAccess,
        /// Through the overlay: readable, writable unless `const` in C
        overlay: MemberAccess,
    },
    /// A field's offset in the overlay differs from the one [`measured`](super::measured) from a value of the type
    MeasuredOffsetDiffers {
        /// The field's name, or its index
        field: String,
        /// Measured from a value
        measured: u32,
        /// In the overlay
        overlay: u32,
    },
}

/// Adds the field offsets and [`TypeLayout`] of every registered type with [`ReflectOverlayLayout`] to its table, which
/// the [`reflection`](super::reflection) source is building. Overlays that don't match their type's reflection go to
/// `errors`, and their types keep reflection only.
pub(crate) fn insert_overlay_layouts(
    schema: &mut Schema,
    registry: &TypeRegistry,
    errors: &mut Vec<ReflectionError>,
) {
    for registration in registry.iter() {
        let Some(ReflectOverlayLayout(overlay)) = registration.data::<ReflectOverlayLayout>()
        else {
            continue;
        };
        let type_info = registration.type_info();
        // final tables had their overlay applied when they were built
        let Some(type_index) = schema
            .type_index_of(type_info.type_id())
            .filter(|type_index| !schema.is_final(*type_index))
        else {
            continue;
        };
        let member_access = registration.data::<ReflectMemberAccess>();
        match overlaid_type_table(schema, type_info, overlay, member_access) {
            Ok(overlaid_table) => {
                if let Some(type_table) = schema.pending_table_mut(type_index) {
                    *type_table = overlaid_table;
                }
            }
            Err(reason) => errors.push(ReflectionError {
                type_name: type_info.type_path(),
                reason: ReflectionErrorReason::OverlayMismatch(reason),
            }),
        }
    }
}

/// The type's table with the overlay's offsets and [`TypeLayout`], all or nothing.
fn overlaid_type_table(
    schema: &Schema,
    type_info: &TypeInfo,
    overlay: &OverlayEntry,
    member_access: Option<&ReflectMemberAccess>,
) -> Result<TypeTable, OverlayMismatchReason> {
    let mut type_table = schema
        .type_index_of(type_info.type_id())
        .and_then(|type_index| schema.type_table(type_index))
        .cloned()
        .ok_or(OverlayMismatchReason::NotInSchema)?;
    let symbols = schema.symbols();
    let variant_tags = match (overlay.layout, type_info) {
        // reflected without fields, only the whole type's layout to add
        (OverlayLayout::Scalar, _) | (OverlayLayout::Struct(_), TypeInfo::Opaque(_)) => {
            Box::default()
        }
        (OverlayLayout::Struct(layout), TypeInfo::Struct(_) | TypeInfo::TupleStruct(_)) => {
            if let TypeInfo::TupleStruct(tuple_struct_info) = type_info {
                check_tuple_field_count(layout, None, tuple_struct_info.field_len())?;
            }
            for (key, member) in type_table.members.iter_mut() {
                if let Member::Field(field) = member {
                    let overlay_field = overlay_field_of(layout, *key, symbols)?;
                    // set only by the measured source, which ran before: a free check of the overlay
                    if let Some(measured) = field.offset_in_type
                        && measured != overlay_field.offset_in_type
                    {
                        return Err(OverlayMismatchReason::MeasuredOffsetDiffers {
                            field: member_name(*key, symbols),
                            measured,
                            overlay: overlay_field.offset_in_type,
                        });
                    }
                    field.offset_in_type = Some(overlay_field.offset_in_type);
                    MemberAccess {
                        readable: field.readable,
                        writable: field.writable,
                    } = access_of_overlaid_field(member_access, *key, &overlay_field, symbols)?;
                }
            }
            Box::default()
        }
        (OverlayLayout::Enum(enum_layout), TypeInfo::Enum(enum_info)) => {
            // the overlay's variant for each Rust variant, by name: overlays can declare variants in another order
            let overlay_variant_of = enum_info
                .iter()
                .map(|variant| {
                    let overlay_variant = enum_layout
                        .variants
                        .iter()
                        .position(|overlay_variant| overlay_variant.name == variant.name())
                        .ok_or(OverlayMismatchReason::VariantNotInOverlay {
                            variant: variant.name(),
                        })?;
                    if let VariantInfo::Tuple(tuple_variant) = variant {
                        check_tuple_field_count(
                            &enum_layout.variants[overlay_variant].layout,
                            Some(variant.name()),
                            tuple_variant.field_len(),
                        )?;
                    }
                    Ok(overlay_variant)
                })
                .collect::<Result<Vec<usize>, _>>()?;
            for (key, member) in type_table.members.iter_mut() {
                // as declared in the variant, for bare and variant keys alike
                let key = key.without_variant();
                if let Member::VariantFields(accesses) = member {
                    for access in accesses.iter_mut() {
                        let overlay_variant = overlay_variant_of[access.variant_index as usize];
                        let overlay_field = overlay_field_of(
                            &enum_layout.variants[overlay_variant].layout,
                            key,
                            symbols,
                        )?;
                        access.offset_in_type = Some(overlay_field.offset_in_type);
                        MemberAccess {
                            readable: access.readable,
                            writable: access.writable,
                        } = access_of_overlaid_field(member_access, key, &overlay_field, symbols)?;
                    }
                }
            }
            overlay_variant_of
                .iter()
                .map(|overlay_variant| &overlay.variants[*overlay_variant])
                .collect()
        }
        _ => return Err(OverlayMismatchReason::KindDiffers),
    };
    type_table.layout = Some(TypeLayout {
        size_of_type: overlay.size_of_type as u32,
        align_of_type: overlay.align_of_type as u32,
        drop_in_place: None,
        variant_tags,
        source: LayoutSource::Overlay,
    });
    type_table.supports_tag_operations = true;
    Ok(type_table)
}

/// The checked overlay field declared for `key`. Struct fields are declared by name, tuple fields as `_0`, `_1`, .. (as
/// `unsafe_c_overlay!` reads them). `#[opaque]` fields only count as `_N`: their other names aren't checked against the
/// real type. Offsets in an enum variant's layout are from the start of the enum.
fn overlay_field_of(
    layout: &Layout,
    key: MemberKey,
    symbols: &SymbolInterner,
) -> Result<OverlayField, OverlayMismatchReason> {
    layout
        .fields
        .iter()
        .find_map(|field| {
            let FieldKind::Data {
                offset_in_overlay,
                opaque,
                c_read_only,
                ..
            } = field.kind
            else {
                return None;
            };
            let declared_for_key = match key {
                MemberKey::Name(name) => !opaque && symbols.name_of(name) == Some(field.name),
                MemberKey::Index(index) => tuple_field_index(field.name) == Some(index),
                // container elements aren't fields; callers pass variant keys without their variant
                MemberKey::Element
                | MemberKey::VariantFieldName { .. }
                | MemberKey::VariantFieldIndex { .. }
                | MemberKey::Static(_)
                | MemberKey::VariantStatic(_) => false,
            };
            declared_for_key.then_some(OverlayField {
                offset_in_type: offset_in_overlay as u32,
                c_read_only,
            })
        })
        .ok_or_else(|| OverlayMismatchReason::FieldNotInOverlay {
            field: member_name(key, symbols),
        })
}

/// What [`overlay_field_of`] found.
struct OverlayField {
    offset_in_type: u32,
    /// `const` in C: scripts mustn't write it either, it guards an invariant of the type
    c_read_only: bool,
}

/// The access of an overlaid field: as C and LuaJIT have it through the overlay (readable, writable unless `const`),
/// whatever is declared. A [`ReflectMemberAccess`] declaration for the field must agree, else scripts on the C path
/// could read or write what the declaration forbids, or the reverse.
fn access_of_overlaid_field(
    member_access: Option<&ReflectMemberAccess>,
    key: MemberKey,
    overlay_field: &OverlayField,
    symbols: &SymbolInterner,
) -> Result<MemberAccess, OverlayMismatchReason> {
    let overlay = MemberAccess {
        readable: true,
        writable: !overlay_field.c_read_only,
    };
    let declared = member_access.and_then(|member_access| {
        member_access
            .members
            .iter()
            .rev()
            .find(|(declared_member, _)| match *declared_member {
                DeclaredMember::Named(field_name) => {
                    symbols.symbol_of(field_name).map(MemberKey::Name) == Some(key)
                }
                DeclaredMember::Indexed(field_index) => MemberKey::Index(field_index) == key,
            })
            .map(|(_, access)| *access)
    });
    match declared {
        Some(declared) if declared != overlay => Err(OverlayMismatchReason::AccessDiffers {
            field: member_name(key, symbols),
            declared,
            overlay,
        }),
        _ => Ok(overlay),
    }
}

/// A member's name for errors.
fn member_name(key: MemberKey, symbols: &SymbolInterner) -> String {
    match key {
        MemberKey::Name(name) | MemberKey::Static(name) | MemberKey::VariantStatic(name) => {
            symbols.name_of(name).unwrap_or_default().to_owned()
        }
        MemberKey::Index(index) => index.to_string(),
        MemberKey::Element => "element".to_owned(),
        MemberKey::VariantFieldName { .. } | MemberKey::VariantFieldIndex { .. } => {
            member_name(key.without_variant(), symbols)
        }
    }
}

/// Fails if the overlay declares another number of tuple fields than reflection has.
fn check_tuple_field_count(
    layout: &Layout,
    variant: Option<&'static str>,
    reflected: usize,
) -> Result<(), OverlayMismatchReason> {
    let declared = layout
        .fields
        .iter()
        .filter(|field| {
            matches!(field.kind, FieldKind::Data { .. }) && tuple_field_index(field.name).is_some()
        })
        .count();
    if declared == reflected {
        Ok(())
    } else {
        Err(OverlayMismatchReason::TupleFieldCountDiffers {
            variant,
            declared,
            reflected,
        })
    }
}

/// `N` for an overlay field named `_N`.
fn tuple_field_index(field_name: &str) -> Option<u32> {
    field_name.strip_prefix('_')?.parse().ok()
}

#[cfg(test)]
mod test {
    use std::any::TypeId;

    use bevy_mod_scripting_ffi::{register_overlays, unsafe_c_overlay};
    use bevy_reflect::{Reflect, TypePath};

    use super::*;
    use crate::sources::reflection::insert_registered_types;

    #[derive(Reflect, Clone, Copy)]
    #[repr(C)]
    struct Point {
        x: f32,
        y: f32,
    }

    unsafe_c_overlay! {
        // SAFETY: `#[repr(C)]`, two f32s
        #[probe(Point { x: 1.1, y: 2.2 })]
        Point as PointC {
            #[probe = 1.1] x: f32,
            #[probe = 2.2] y: f32,
        }
    }

    #[derive(Reflect, Clone, Copy)]
    #[repr(C)]
    struct Pair(f32, u32);

    unsafe_c_overlay! {
        // SAFETY: `#[repr(C)]`, an f32 then a u32
        #[probe(Pair(1.1, 0x1122_3344))]
        Pair as PairC {
            #[opaque] #[probe = 1.1] _0: f32,
            #[opaque] #[probe = 0x1122_3344] _1: u32,
        }
    }

    /// `On` declared first in the overlay, second in Rust
    #[derive(Reflect, Clone, Copy)]
    #[repr(C, u8)]
    enum Mode {
        Off,
        On { level: f32 },
    }

    unsafe_c_overlay! {
        // SAFETY: `#[repr(C, u8)]`: a u8 tag, then the payload at its alignment
        enum Mode as ModeC {
            #[tag] tag: [u8; 1],
            #[probe(Mode::On { level: 1.1 })]
            On { #[pad] _p0: [u8; 3], #[probe = 1.1] level: f32 },
            Off {},
        }
    }

    /// Mismatch: an `#[opaque]` name isn't checked, so it can't stand for the reflected `id`
    #[derive(Reflect, Clone, Copy)]
    #[repr(C)]
    struct Hidden {
        id: u32,
    }

    unsafe_c_overlay! {
        // SAFETY: `#[repr(C)]`, one u32
        #[probe(Hidden { id: 0x1122_3344 })]
        Hidden as HiddenC {
            #[opaque] #[probe = 0x1122_3344] id: u32,
        }
    }

    /// Mismatch: reflection renumbers the `f32` to field 0
    #[derive(Reflect, Clone, Copy)]
    #[repr(C)]
    struct Skipping(#[reflect(ignore)] u32, f32);

    unsafe_c_overlay! {
        // SAFETY: `#[repr(C)]`, a u32 then an f32
        #[probe(Skipping(0x1122_3344, 1.1))]
        Skipping as SkippingC {
            #[opaque] #[probe = 0x1122_3344] _0: u32,
            #[opaque] #[probe = 1.1] _1: f32,
        }
    }

    #[test]
    fn overlaid_types_get_offsets_and_layouts() {
        let mut registry = TypeRegistry::new();
        registry.register::<Point>();
        registry.register::<Pair>();
        registry.register::<Mode>();
        registry.register_type_data::<Point, ReflectOverlayLayout>();
        registry.register_type_data::<Pair, ReflectOverlayLayout>();
        registry.register_type_data::<Mode, ReflectOverlayLayout>();
        registry.register::<Hidden>();
        registry.register::<Skipping>();
        registry.register_type_data::<Hidden, ReflectOverlayLayout>();
        registry.register_type_data::<Skipping, ReflectOverlayLayout>();
        // every overlay of the ffi crate, with its type: none may mismatch
        register_overlays(&mut registry);
        // declared access must agree with the overlay's: `y` does, `Dir2`'s `const` vector can't be writable, and
        // `Vec2.x` can't be hidden while C reads it
        let mut declare = |type_id: TypeId, member_access: ReflectMemberAccess| {
            registry.get_mut(type_id).unwrap().insert(member_access);
        };
        declare(
            TypeId::of::<Point>(),
            ReflectMemberAccess::default().field_named("y", MemberAccess::READ_WRITE),
        );
        declare(
            TypeId::of::<bevy_math::Dir2>(),
            ReflectMemberAccess::default().field_at(0, MemberAccess::READ_WRITE),
        );
        declare(
            TypeId::of::<bevy_math::Vec2>(),
            ReflectMemberAccess::default().field_named("x", MemberAccess::HIDDEN),
        );

        let mut schema = Schema::default();
        let mut errors =
            insert_registered_types(&mut schema, &registry, &mut bevy_ecs::world::World::new());

        // mismatched overlays are reported and not applied, the rest is
        errors.sort_by_key(|error| error.type_name);
        let mismatch = |type_name, reason| ReflectionError {
            type_name,
            reason: ReflectionErrorReason::OverlayMismatch(reason),
        };
        assert_eq!(
            errors,
            [
                mismatch(
                    bevy_math::Dir2::type_path(),
                    OverlayMismatchReason::AccessDiffers {
                        field: "0".to_owned(),
                        declared: MemberAccess::READ_WRITE,
                        overlay: MemberAccess::READ_ONLY,
                    }
                ),
                mismatch(
                    Hidden::type_path(),
                    OverlayMismatchReason::FieldNotInOverlay {
                        field: "id".to_owned()
                    }
                ),
                mismatch(
                    Skipping::type_path(),
                    OverlayMismatchReason::TupleFieldCountDiffers {
                        variant: None,
                        declared: 2,
                        reflected: 1
                    }
                ),
                mismatch(
                    bevy_math::Vec2::type_path(),
                    OverlayMismatchReason::AccessDiffers {
                        field: "x".to_owned(),
                        declared: MemberAccess::HIDDEN,
                        overlay: MemberAccess::READ_WRITE,
                    }
                ),
            ]
        );

        let name = |name: &str| MemberKey::Name(schema.symbols().symbol_of(name).unwrap());
        let table_of = |type_id: TypeId| {
            schema
                .type_table(schema.type_index_of(type_id).unwrap())
                .unwrap()
        };
        // fields `const` in C aren't writable
        let field_offset = |member: Option<&Member>| match member {
            Some(Member::Field(field)) => (field.offset_in_type, field.writable),
            _ => panic!("not a field"),
        };
        let variant_offsets = |member: Option<&Member>| match member {
            Some(Member::VariantFields(accesses)) => accesses
                .iter()
                .map(|access| (access.variant_index, access.offset_in_type, access.writable))
                .collect::<Vec<_>>(),
            _ => panic!("not a variant field"),
        };

        // struct fields by name, tuple fields by index
        let point = table_of(TypeId::of::<Point>());
        assert_eq!(field_offset(point.member(name("y"))), (Some(4), true));
        assert_eq!(point.layout.as_ref().unwrap().size_of_type, 8);
        let pair = table_of(TypeId::of::<Pair>());
        assert_eq!(
            field_offset(pair.member(MemberKey::Index(1))),
            (Some(4), true)
        );
        // a mismatched overlay keeps the layout measured from a value: reflected field 0 is the `f32` past the ignored
        // `u32`
        let skipping = table_of(TypeId::of::<Skipping>());
        assert_eq!(
            field_offset(skipping.member(MemberKey::Index(0))),
            (Some(4), true)
        );
        assert_eq!(
            skipping.layout.as_ref().map(|layout| layout.source),
            Some(LayoutSource::Measured)
        );
        assert_eq!(
            point.layout.as_ref().map(|layout| layout.source),
            Some(LayoutSource::Overlay)
        );
        // the ffi crate's own: a checked field, and an opaque `_N` of a `#[read_only]` overlay
        let vec3 = table_of(TypeId::of::<bevy_math::Vec3>());
        assert_eq!(field_offset(vec3.member(name("z"))), (Some(8), true));
        let dir3 = table_of(TypeId::of::<bevy_math::Dir3>());
        assert_eq!(
            field_offset(dir3.member(MemberKey::Index(0))),
            (Some(0), false)
        );

        // enum variants matched by name: `On` is variant 1 in Rust, 0 in the overlay
        let mode = table_of(TypeId::of::<Mode>());
        assert_eq!(
            variant_offsets(mode.member(name("level"))),
            [(1, Some(4), true)]
        );
        let tags: Vec<&[u8]> = mode
            .layout
            .as_ref()
            .unwrap()
            .variant_tags
            .iter()
            .map(|tag| tag.tag)
            .collect();
        assert_eq!(tags, [[0u8].as_slice(), [1u8].as_slice()]);

        // `Some(u8)`: tag then value
        let option = table_of(TypeId::of::<Option<u8>>());
        assert_eq!(
            variant_offsets(option.member(MemberKey::Index(0))),
            [(1, Some(1), true)]
        );

        // niche: `Some` is untagged (empty tag), `None` is the zero; the overlay declares `Some` first. Writing 0 would
        // make it `None`, so its value isn't writable
        let niche = table_of(TypeId::of::<Option<core::num::NonZeroU32>>());
        assert_eq!(
            variant_offsets(niche.member(MemberKey::Index(0))),
            [(1, Some(0), false)]
        );
        let tags: Vec<&[u8]> = niche
            .layout
            .as_ref()
            .unwrap()
            .variant_tags
            .iter()
            .map(|tag| tag.tag)
            .collect();
        assert_eq!(tags, [[0u8; 4].as_slice(), [].as_slice()]);
    }
}
