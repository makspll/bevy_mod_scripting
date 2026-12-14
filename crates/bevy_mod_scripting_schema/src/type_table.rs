//! What dispatch reads: one table per type, telling what each name on the type is and how to reach it.

use std::any::TypeId;

use crate::{FunctionId, Symbol, TypeIndex, TypeLayout};

/// Every member of one type, resolved when the table is built.
#[derive(Clone, Debug)]
pub struct TypeTable {
    /// This table's index in the [`Schema`](crate::Schema)
    pub type_index: TypeIndex,
    /// The Rust type, `None` for script-declared types
    pub type_id: Option<TypeId>,
    /// The type's name, for errors and docs
    pub type_name: Symbol,
    /// Fields and methods, sorted by key. Scripts index fields and methods alike (`r.foo`), so one search answers what a
    /// key is; where a method and a field share a name, the method was kept when the table was built. Operators are
    /// methods named after them, as script functions are today.
    pub members: Box<[(MemberKey, Member)]>,
    /// Present when the type's fields can be reached by offset
    pub layout: Option<TypeLayout>,
}

/// What a member is found by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MemberKey {
    /// Struct fields and methods, `t.health`, `v:length()`
    Name(Symbol),
    /// Fields of tuples and tuple structs, which are reachable by index only, 0-based (`t[1]` in Lua is index 0)
    Index(u32),
}

/// What a key on a type is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Member {
    /// A field of a struct, tuple struct or tuple
    Field(FieldAccess),
    /// A field of enum variants: several variants can have a field of the same name, at different indices and of
    /// different types, so there is one access per variant having it, in variant order. The active variant picks one.
    VariantFields(Box<[VariantFieldAccess]>),
    /// A script function, called as a method or a static function
    Method(FunctionId),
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
}

impl TypeTable {
    /// A table without members, for types with no fields or methods yet.
    pub fn without_members(type_id: Option<TypeId>, type_name: Symbol) -> Self {
        Self {
            // set by `Schema::insert_type_table`
            type_index: TypeIndex(u32::MAX),
            type_id,
            type_name,
            members: Box::new([]),
            layout: None,
        }
    }

    /// What `key` is on this type, `None` if the type has no such member.
    pub fn member(&self, key: MemberKey) -> Option<&Member> {
        // open decision: binary search over a sorted slice, or a hash map per table
        self.members
            .binary_search_by_key(&key, |(member_key, _)| *member_key)
            .ok()
            .map(|position| &self.members[position].1)
    }
}
