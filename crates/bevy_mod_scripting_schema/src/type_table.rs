//! What dispatch reads: one table per type, telling what each name on the type is and how to reach it.

use std::{any::TypeId, sync::Arc};

use bevy_ecs::{
    component::{ComponentId, Components},
    resource::IS_RESOURCE,
};
use bevy_reflect::Reflect;

use crate::{FunctionId, Symbol, TypeIndex, TypeLayout};

/// Every member of one type, resolved when the table is built.
#[derive(Clone, Debug)]
pub struct TypeTable {
    /// This table's index in the [`Schema`](crate::Schema)
    pub type_index: TypeIndex,
    /// What values of the type are: a Rust type, or bytes laid out for a script-declared type
    pub backing: Backing,
    /// The type's name, for errors and docs
    pub type_name: Symbol,
    /// Fields, variants and methods, sorted by key. Scripts index them alike (`r.foo`), so one search answers what a key
    /// is; where names clash, the table keeps methods over variants over fields. Operators are methods named after
    /// them, as script functions are today.
    pub members: Box<[(MemberKey, Member)]>,
    /// Present when the type's fields can be reached by offset
    pub layout: Option<TypeLayout>,
    /// The type as a component or resource in the world the schema was built for: BMS assumes one world
    pub component: Option<ComponentKind>,
    /// The type has `ReflectBundle` type data
    pub is_bundle: bool,
    /// For asset types, the component id of their `Assets<T>` resource, if it was in the world when the table was built
    pub assets_component_id: Option<ComponentId>,
    /// Finds a key's position in `members`, rebuilt by [`Schema::insert_type_table`](crate::Schema::insert_type_table)
    pub(crate) member_slots: MemberSlots,
    /// Set true for enums who have a correct layout set in [`Self::layout`], togethere with correct per-member offset data
    pub(crate) supports_tag_operations: bool,
}

/// What a registered component is. Bevy's resources are components too, but a type is only ever used as one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComponentKind {
    /// A component which isn't a resource
    Component(ComponentId),
    /// A resource
    Resource(ComponentId),
}

impl ComponentKind {
    /// What `type_id` is registered as in `components`, if it is.
    pub fn registered(components: &Components, type_id: TypeId) -> Option<Self> {
        let component_id = components.get_id(type_id)?;
        // `derive(Resource)` requires `IsResource`
        let is_resource = components
            .get_info(component_id)?
            .required_components()
            .iter_direct_ids()
            .any(|required_id| required_id == IS_RESOURCE);
        Some(if is_resource {
            Self::Resource(component_id)
        } else {
            Self::Component(component_id)
        })
    }

    /// The id, whichever it is
    pub fn id(self) -> ComponentId {
        match self {
            Self::Component(component_id) | Self::Resource(component_id) => component_id,
        }
    }
}

/// A perfect hash of a table's member keys: one multiply and shift give the only position a key can be at.
///
/// Keys are integers already ([`Symbol`]s and indices), so no string is hashed. The seed is searched for when the table
/// is inserted, until no two keys share a slot.
#[derive(Clone, Debug, Default)]
pub(crate) struct MemberSlots {
    seed: u64,
    shift: u32,
    /// The member position in each slot, `u16::MAX` where empty. Empty when not built: lookups search instead
    slots: Box<[u16]>,
}

impl MemberSlots {
    const EMPTY: u16 = u16::MAX;
    const SEEDS_PER_SIZE: u64 = 64;
    /// Sizes tried, doubling from the smallest: up to 32 times it
    const SIZES_TRIED: u32 = 6;
    /// Larger tables are searched instead. Up to this, measured on random symbol sets, a seed is always found within
    /// [`Self::SIZES_TRIED`], in at most 64 KiB of slots (only tables with hundreds of methods get that large)
    pub(crate) const MAX_HASHED_KEYS: usize = 512;

    /// The slots of `keys`, empty if there are more than [`Self::MAX_HASHED_KEYS`] or no seed was found (lookups then
    /// binary search).
    /// Faster than any stock perfect hashing crate.
    pub(crate) fn new(keys: impl ExactSizeIterator<Item = MemberKey> + Clone) -> Self {
        let key_count = keys.len();
        if key_count == 0 || key_count > Self::MAX_HASHED_KEYS {
            return Self::default();
        }
        // at most half full, growing when no seed separates the keys
        let smallest_bits = (usize::BITS - (key_count - 1).leading_zeros()) + 1;
        for size_bits in smallest_bits..smallest_bits + Self::SIZES_TRIED {
            for attempt in 0..Self::SEEDS_PER_SIZE {
                let seed = split_mix(attempt) | 1;
                let shift = u64::BITS - size_bits;
                let mut slots = vec![Self::EMPTY; 1 << size_bits].into_boxed_slice();
                let separated = keys.clone().enumerate().all(|(position, key)| {
                    let slot = &mut slots[slot_of(key, seed, shift)];
                    let free = *slot == Self::EMPTY;
                    *slot = position as u16;
                    free
                });
                if separated {
                    return Self { seed, shift, slots };
                }
            }
        }
        Self::default()
    }

    /// The only position `key` can be at: `Some(None)` if its slot is empty, `None` when not built.
    #[inline]
    fn position(&self, key: MemberKey) -> Option<Option<usize>> {
        if self.slots.is_empty() {
            return None;
        }
        let position = *self.slots.get(slot_of(key, self.seed, self.shift))?;
        Some((position != Self::EMPTY).then_some(usize::from(position)))
    }

    /// A seed was found, so lookups hash rather than search.
    #[cfg(test)]
    pub(crate) fn is_built(&self) -> bool {
        !self.slots.is_empty()
    }
}

#[inline]
fn slot_of(key: MemberKey, seed: u64, shift: u32) -> usize {
    let key_bits = match key {
        MemberKey::Name(Symbol(symbol)) => u64::from(symbol),
        MemberKey::Index(index) => (1 << 32) | u64::from(index),
        MemberKey::Element => 2 << 32,
        MemberKey::VariantFieldName {
            variant_index,
            name: Symbol(symbol),
        } => ((3 | u64::from(variant_index) << 3) << 32) | u64::from(symbol),
        MemberKey::VariantFieldIndex {
            variant_index,
            index,
        } => ((4 | u64::from(variant_index) << 3) << 32) | u64::from(index),
        MemberKey::Static(Symbol(symbol)) => (5 << 32) | u64::from(symbol),
        MemberKey::VariantStatic(Symbol(symbol)) => (6 << 32) | u64::from(symbol),
    };
    (key_bits.wrapping_mul(seed) >> shift) as usize
}

/// Seeds for [`MemberSlots`]: well mixed and the same on every run.
fn split_mix(counter: u64) -> u64 {
    let mut mixed = counter.wrapping_add(0x9E37_79B9_7F4A_7C15);
    mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    mixed ^ (mixed >> 31)
}

/// What values of a type are, see [`TypeTable::backing`].
#[derive(Clone, Copy, Debug)]
pub enum Backing {
    /// A Rust type, reachable by pointer and by reflection
    Rust {
        /// The type
        type_id: TypeId,
        /// Turns a pointer to a value of the type into reflection: `bevy_reflect::ReflectFromPtr`'s cast, checked when
        /// the table was built to be for this very type (type data can be overwritten with another type's). Lets a
        /// [`Place`](crate::Place) reached by offset go on by reflection. The pointer must point to a value of the type.
        reflect_from_ptr: fn(*mut ()) -> *mut dyn Reflect,
    },
    /// A Rust type without `ReflectFromPtr`, so reached through reflection only, from the value holding it: tuples,
    /// arrays and `Cow<'static, [T]>` (bevy_reflect 0.20 registers none for them), unregistered and dynamic types
    ReflectionOnly {
        /// The type
        type_id: TypeId,
    },
    /// A script-declared type: bytes laid out by [`TypeTable::layout`], reached by offset
    Script,
}

impl Backing {
    /// The Rust type, `None` for script-declared types
    pub fn type_id(&self) -> Option<TypeId> {
        match self {
            Backing::Rust { type_id, .. } | Backing::ReflectionOnly { type_id } => Some(*type_id),
            Backing::Script => None,
        }
    }
}

/// What a member is found by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MemberKey {
    /// Struct fields and methods, `t.health`, `v:length()`
    Name(Symbol),
    /// Fields of tuples and tuple structs, which are reachable by index only, 0-based (`t[1]` in Lua is index 0)
    Index(u32),
    /// Every element of a list, array or map, whose key is only known at access time (`v[i]`, `m[k]`)
    Element,
    /// A field of one struct variant, by name: `width` after `shape.Rect`
    VariantFieldName {
        /// The variant
        variant_index: u32,
        /// The field
        name: Symbol,
    },
    /// A field of one tuple variant, by index: `0` after `result.Ok`
    VariantFieldIndex {
        /// The variant
        variant_index: u32,
        /// The field, 0-based
        index: u32,
    },
    /// What a name is on the type itself, resolved at freeze: its own function (`Vec3.splat`), else its variant
    /// (`Option.None`), else its groups' function (`new` in `Vec3.new{..}`). Apart from [`MemberKey::Name`] so a field
    /// or a value's group function of the same name doesn't hide it
    Static(Symbol),
    /// A function shared by the variants' group functions, reached on a variant: `new` in `Shape.Rect.new{..}`
    VariantStatic(Symbol),
}

impl MemberKey {
    /// This field's key within one variant, `None` for [`MemberKey::Element`] and keys already within a variant.
    #[inline]
    pub fn in_variant(self, variant_index: u32) -> Option<Self> {
        match self {
            MemberKey::Name(name) => Some(MemberKey::VariantFieldName {
                variant_index,
                name,
            }),
            MemberKey::Index(index) => Some(MemberKey::VariantFieldIndex {
                variant_index,
                index,
            }),
            _ => None,
        }
    }

    /// The field's key without its variant: as declared in the variant, and as its bare key.
    pub fn without_variant(self) -> Self {
        match self {
            MemberKey::VariantFieldName { name, .. } => MemberKey::Name(name),
            MemberKey::VariantFieldIndex { index, .. } => MemberKey::Index(index),
            key => key,
        }
    }
}

/// The value of a unit variant (`Option.None`), built once with its table and owned by it: it's constant, so read in
/// place by anything taking the enum by reference, without claims, for as long as the schema is borrowed.
#[derive(Clone, Debug)]
pub struct UnitValue(pub Arc<dyn Reflect>);

impl PartialEq for UnitValue {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::addr_eq(Arc::as_ptr(&self.0), Arc::as_ptr(&other.0))
    }
}

impl Eq for UnitValue {}

/// What a key on a type is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Member {
    /// A field of a struct, tuple struct or tuple
    Field(FieldAccess),
    /// A field of enum variants. Under its bare key (`shape.radius`): one access per variant having it, in variant
    /// order, all of one type, the active variant picks one; keys whose type differs between variants have no bare
    /// entry. Under a [`MemberKey::VariantFieldName`] / [`MemberKey::VariantFieldIndex`] (`shape.Rect.width`): that
    /// variant's one access.
    VariantFields(Box<[VariantFieldAccess]>),
    /// A variant of an enum, by its name (`shape.Rect`): the keys after it are its fields
    Variant {
        /// The variant
        variant_index: u32,
        /// A unit variant's value, `None` for other variants and enums that can't be built by reflection
        unit: Option<UnitValue>,
    },
    /// A script function, called as a method or a static function
    Method(FunctionId),
    /// A function of a group, under [`MemberKey::Static`] / [`MemberKey::VariantStatic`]: called with the type (or
    /// variant) it's reached on as its first argument
    Shared(FunctionId),
    /// The elements of a list, array, map or set, under [`MemberKey::Element`]
    Element(ElementAccess),
}

/// How elements of a container are reached, see [`Member::Element`]. Knowing the element type at index time lets the
/// steps after an element use the element type's members (and offsets) again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ElementAccess {
    /// The type of a map's or set's keys (a set's key is its element), `None` for lists and arrays, whose keys are
    /// positions
    pub key_type: Option<TypeIndex>,
    /// The type of the elements (a map's values)
    pub element_type: TypeIndex,
    /// The length of an array, `None` for lists, maps and sets. An array's elements sit at `position * size` of the
    /// element type, so they can be reached by offset
    pub array_length: Option<u32>,
    /// Scripts may read the elements
    pub readable: bool,
    /// Scripts may write the elements. Not for sets: changing an element in place would break its hash or order
    pub writable: bool,
}

/// How to reach a field: always by index through reflection, by offset as well when the type's layout is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldAccess {
    /// The field's index for `Struct::field_at` / `TupleStruct::field` / `Tuple::field`, resolved from its name when the
    /// table was built. Always valid on a reflected value of the type.
    pub field_index: u32,
    /// The type the field holds
    pub field_type: TypeIndex,
    /// Bytes from the start of the type to the field. Only valid on a pointer to the concrete type, not on a reflected
    /// stand-in such as a `DynamicStruct`, so using it is optional.
    pub offset_in_type: Option<u32>,
    /// Scripts may read the field
    pub readable: bool,
    /// Scripts may write the field. Not for fields guarding an invariant, such as the `const` fields of the type's
    /// `bevy_mod_scripting_ffi` overlay (`Dir3`'s vector)
    pub writable: bool,
}

/// How to reach a field of one enum variant. The active variant can change, so it is checked on every access: through
/// reflection, or from the value's bytes with [`TypeLayout::variant_tags`] on a pointer to the concrete type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VariantFieldAccess {
    /// The variant the field belongs to
    pub variant_index: u32,
    /// The field's index within the variant
    pub field_index: u32,
    /// The type the field holds
    pub field_type: TypeIndex,
    /// Bytes from the start of the enum to the field when the variant is active, as for
    /// [`FieldAccess::offset_in_type`]. Only enums with an `bevy_mod_scripting_ffi` overlay have one.
    pub offset_in_type: Option<u32>,
    /// As [`FieldAccess::readable`]
    pub readable: bool,
    /// As [`FieldAccess::writable`]
    pub writable: bool,
}

impl TypeTable {
    /// A table without members, for types with no fields or methods yet.
    pub fn without_members(backing: Backing, type_name: Symbol) -> Self {
        Self {
            // set by `Schema::insert_type_table`
            type_index: TypeIndex(u32::MAX),
            backing,
            type_name,
            members: Box::new([]),
            layout: None,
            component: None,
            is_bundle: false,
            assets_component_id: None,
            member_slots: MemberSlots::default(),
            supports_tag_operations: false,
        }
    }

    /// The id of the type as a component, resources included
    pub fn component_id(&self) -> Option<ComponentId> {
        self.component.map(ComponentKind::id)
    }

    /// The Rust type, `None` for script-declared types
    pub fn type_id(&self) -> Option<TypeId> {
        self.backing.type_id()
    }

    /// What `key` is on this type, `None` if the type has no such member.
    #[inline]
    pub fn member(&self, key: MemberKey) -> Option<&Member> {
        self.member_position(key)
            .map(|position| &self.members[position].1)
    }

    /// The value of the unit variant at `variant_index`, `None` for other variants. Searches the members: enum tables
    /// are small, and a variant may be shadowed under its name.
    pub fn unit_value(&self, variant_index: u32) -> Option<&dyn Reflect> {
        self.members.iter().find_map(|(_, member)| match member {
            Member::Variant {
                variant_index: index,
                unit: Some(unit),
            } if *index == variant_index => Some(&*unit.0),
            _ => None,
        })
    }

    /// Where `key` is in [`TypeTable::members`], `None` if the type has no such member.
    #[inline]
    pub fn member_position(&self, key: MemberKey) -> Option<usize> {
        match self.member_slots.position(key) {
            // one slot to check: the key there may be another one
            Some(position) => position.filter(|position| {
                self.members
                    .get(*position)
                    .is_some_and(|(member_key, _)| *member_key == key)
            }),
            None => self
                .members
                .binary_search_by_key(&key, |(member_key, _)| *member_key)
                .ok(),
        }
    }

    /// True for enums which have correct layout information set and can have its tag bytes read/written using this information safely
    #[inline]
    pub fn supports_tag_operations(&self) -> bool {
        self.supports_tag_operations
    }
}
