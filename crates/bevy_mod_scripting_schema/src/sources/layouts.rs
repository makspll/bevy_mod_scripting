//! Offsets for types whose layout is known at compile time: `offset_of!` from the bindings codegen, and the
//! `bevy_mod_scripting_ffi` overlays.
//!
//! Adds [`FieldAccess::offset_in_type`](crate::FieldAccess::offset_in_type) and the [`TypeLayout`] to the type's
//! [`reflection`](super::reflection) table; the field indices stay, for reflected values of the type.
//!
//! Enum fields get offsets and variant tags from the overlays only: `offset_of!` can't name enum fields on stable, and
//! the tag encoding (width, niches) is what the overlays probe. Enums the overlays can't describe (e.g. niches with
//! several data variants) keep reflection.
//!
//! Overlays are found through [`ReflectOverlayLayout`] type data:
//! ```text
//! register_ffi_overlays(&mut registry);                       // the ffi crate's own overlays, on registered types
//! registry.register_type_data::<MyType, ReflectOverlayLayout>(); // overlays made elsewhere
//! reflection::insert_registered_types(&mut schema, &registry);
//! insert_overlay_layouts(&mut schema, &registry);
//! ```

use bevy_mod_scripting_ffi::{
    FfiField, OverlayEntry,
    layout::{FieldKind, Layout, OverlayLayout},
    overlays,
};
use bevy_reflect::{CreateTypeData, TypeInfo, TypeRegistry};

use crate::{Member, MemberKey, Schema, SymbolInterner, TypeLayout};

/// Type data: the type's overlay from `bevy_mod_scripting_ffi`, see [`insert_overlay_layouts`].
#[derive(Clone, Copy)]
pub struct ReflectOverlayLayout(pub OverlayEntry);

impl<T: FfiField + 'static> CreateTypeData<T> for ReflectOverlayLayout {
    fn create_type_data(_: ()) -> Self {
        Self(OverlayEntry::of::<T>())
    }
}

/// Adds [`ReflectOverlayLayout`] to every type in `registry` with an overlay in `bevy_mod_scripting_ffi`. Types not
/// registered are skipped: without a registration they have no table to add a layout to.
pub fn register_ffi_overlays(registry: &mut TypeRegistry) {
    for overlay in overlays() {
        if let Some(registration) = registry.get_mut(overlay.type_id) {
            registration.insert(ReflectOverlayLayout(overlay));
        }
    }
}

/// Adds the field offsets and [`TypeLayout`] of every registered type with [`ReflectOverlayLayout`] to its table, which
/// the [`reflection`](super::reflection) source built before.
pub fn insert_overlay_layouts(schema: &mut Schema, registry: &TypeRegistry) {
    for registration in registry.iter() {
        let Some(ReflectOverlayLayout(overlay)) = registration.data::<ReflectOverlayLayout>()
        else {
            continue;
        };
        let Some(mut type_table) = schema
            .type_index_of(registration.type_id())
            .and_then(|type_index| schema.type_table(type_index))
            .cloned()
        else {
            continue;
        };
        let symbols = schema.symbols();
        let variant_tags = match overlay.layout {
            OverlayLayout::Scalar => Box::default(),
            OverlayLayout::Struct(layout) => {
                for (key, member) in type_table.members.iter_mut() {
                    if let Member::Field(field) = member {
                        field.offset_in_type = offset_of_field(layout, *key, symbols);
                    }
                }
                Box::default()
            }
            OverlayLayout::Enum(enum_layout) => {
                let TypeInfo::Enum(enum_info) = registration.type_info() else {
                    continue;
                };
                // the overlay's variant for each Rust variant, by name: overlays can declare variants in another order
                let Some(overlay_variant_of) = enum_info
                    .iter()
                    .map(|variant| {
                        enum_layout
                            .variants
                            .iter()
                            .position(|overlay_variant| overlay_variant.name == variant.name())
                    })
                    .collect::<Option<Vec<usize>>>()
                else {
                    continue;
                };
                for (key, member) in type_table.members.iter_mut() {
                    if let Member::VariantFields(accesses) = member {
                        for access in accesses.iter_mut() {
                            let overlay_variant = overlay_variant_of[access.variant_index as usize];
                            access.offset_in_type = offset_of_field(
                                &enum_layout.variants[overlay_variant].layout,
                                *key,
                                symbols,
                            );
                        }
                    }
                }
                overlay_variant_of
                    .iter()
                    .map(|overlay_variant| &overlay.variants[*overlay_variant])
                    .collect()
            }
        };
        type_table.layout = Some(TypeLayout {
            size_of_type: overlay.size_of_type as u32,
            align_of_type: overlay.align_of_type as u32,
            drop_in_place: None,
            variant_tags,
        });
        schema.insert_type_table(type_table);
    }
}

/// The offset of the overlay field declared for `key`, `None` if the overlay doesn't declare it. Struct fields are
/// declared by name, tuple fields as `_0`, `_1`, .. (as `unsafe_c_overlay!` reads them). Offsets in an enum variant's
/// layout are from the start of the enum.
fn offset_of_field(layout: &Layout, key: MemberKey, symbols: &SymbolInterner) -> Option<u32> {
    layout.fields.iter().find_map(|field| {
        let FieldKind::Data {
            offset_in_overlay, ..
        } = field.kind
        else {
            return None;
        };
        let declared_for_key = match key {
            MemberKey::Name(name) => symbols.name_of(name) == Some(field.name),
            MemberKey::Index(index) => {
                field
                    .name
                    .strip_prefix('_')
                    .and_then(|digits| digits.parse::<u32>().ok())
                    == Some(index)
            }
        };
        declared_for_key.then_some(offset_in_overlay as u32)
    })
}

#[cfg(test)]
mod test {
    use std::any::TypeId;

    use bevy_mod_scripting_ffi::unsafe_c_overlay;
    use bevy_reflect::Reflect;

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

    #[test]
    fn overlaid_types_get_offsets_and_layouts() {
        let mut registry = TypeRegistry::new();
        registry.register::<Point>();
        registry.register::<Pair>();
        registry.register::<Mode>();
        registry.register::<Option<u8>>();
        registry.register::<Option<core::num::NonZeroU32>>();
        registry.register_type_data::<Point, ReflectOverlayLayout>();
        registry.register_type_data::<Pair, ReflectOverlayLayout>();
        registry.register_type_data::<Mode, ReflectOverlayLayout>();
        // `Option<u8>` from the ffi crate's own overlays
        register_ffi_overlays(&mut registry);

        let mut schema = Schema::default();
        insert_registered_types(&mut schema, &registry);
        insert_overlay_layouts(&mut schema, &registry);

        let name = |name: &str| MemberKey::Name(schema.symbols().symbol_of(name).unwrap());
        let table_of = |type_id: TypeId| {
            schema
                .type_table(schema.type_index_of(type_id).unwrap())
                .unwrap()
        };
        let field_offset = |member: Option<&Member>| match member {
            Some(Member::Field(field)) => field.offset_in_type,
            _ => panic!("not a field"),
        };
        let variant_offsets = |member: Option<&Member>| match member {
            Some(Member::VariantFields(accesses)) => accesses
                .iter()
                .map(|access| (access.variant_index, access.offset_in_type))
                .collect::<Vec<_>>(),
            _ => panic!("not a variant field"),
        };

        // struct fields by name, tuple fields by index
        let point = table_of(TypeId::of::<Point>());
        assert_eq!(field_offset(point.member(name("y"))), Some(4));
        assert_eq!(point.layout.as_ref().unwrap().size_of_type, 8);
        let pair = table_of(TypeId::of::<Pair>());
        assert_eq!(field_offset(pair.member(MemberKey::Index(1))), Some(4));

        // enum variants matched by name: `On` is variant 1 in Rust, 0 in the overlay
        let mode = table_of(TypeId::of::<Mode>());
        assert_eq!(variant_offsets(mode.member(name("level"))), [(1, Some(4))]);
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
            [(1, Some(1))]
        );

        // niche: `Some` is untagged (empty tag), `None` is the zero; the overlay declares `Some` first
        let niche = table_of(TypeId::of::<Option<core::num::NonZeroU32>>());
        assert_eq!(
            variant_offsets(niche.member(MemberKey::Index(0))),
            [(1, Some(0))]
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
