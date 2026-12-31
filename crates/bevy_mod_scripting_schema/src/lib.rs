//! The structure of scripted types, resolved once.
//!
//! Script access is split in two:
//! - **structure**: which fields and methods a type has, where they are and what type they hold. Fixed per type, so it is
//!   resolved when types and functions are registered, into one [`TypeTable`] per type.
//! - **access**: getting from a value to one of its fields. Done per operation by the crates above this one, following
//!   what the tables say (an offset, or one `bevy_reflect` call with a known index).
//!
//! ```text
//! structure, once:  tables[Player].member(Name("stats"))  -> Field { field_index: 2, field_type: Stats, offset_in_type: None }
//!                   tables[Stats].member(Name("health"))  -> Field { field_index: 0, field_type: f32, offset_in_type: Some(0) }
//! access, per op:   pointer to the component -> field_at(2) -> field_at(0) -> read f32
//!                   (with a pointer to a concrete `Stats`, the last step can be `+ 0` instead)
//! ```
//!
//! Tables come from three [`sources`]: reflection (any registered type), layouts known at compile time (codegen
//! and the `bevy_mod_scripting_ffi` overlays) and script declarations (script components with a raw layout).

pub mod identifiers;
pub mod layout;
pub mod member_access;
pub mod place;
pub mod schema;
pub mod sources;
pub mod symbols;
pub mod type_table;

pub use identifiers::{FunctionId, Symbol, TypeIndex};
pub use layout::{LayoutSource, TypeLayout};
pub use member_access::{DeclaredMember, MemberAccess, ReflectMemberAccess};
pub use place::{ElementKey, Place, PlaceError, Segment, Step};
pub use schema::{Schema, SchemaError, SchemaId};
pub use symbols::SymbolInterner;
pub use type_table::{
    Backing, ComponentKind, ElementAccess, FieldAccess, Member, MemberKey, TypeTable, UnitValue,
    VariantFieldAccess,
};
