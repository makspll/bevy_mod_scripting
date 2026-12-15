//! Byte layouts of types whose fields can be reached by offset.
//!
//! One description for every source of layouts: `offset_of!` from codegen, the `bevy_mod_scripting_ffi` overlays, and
//! layouts computed for script-declared types (see [`sources::script`](crate::sources::script)). Field offsets are on
//! the fields' members ([`FieldAccess::offset_in_type`](crate::FieldAccess::offset_in_type)), this holds what is true
//! of the whole type. Layouts [`measured`](crate::sources::measured) from a value are Rust's own: see [`LayoutSource`].

use bevy_mod_scripting_ffi::layout::VariantBytes;

/// Where a [`TypeLayout`] came from, so code reaching values from outside Rust knows whether it may.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutSource {
    /// A `bevy_mod_scripting_ffi` overlay: a C view of the type, for C and LuaJIT too
    Overlay,
    /// [`Measured`](crate::sources::measured) from a value: the `repr(Rust)` layout, for offsets taken in Rust only
    Measured,
}

/// The byte layout of a whole type.
#[derive(Clone, Debug)]
pub struct TypeLayout {
    /// `size_of` the type
    pub size_of_type: u32,
    /// `align_of` the type
    pub align_of_type: u32,
    /// Drops a value of the type in place, `None` if it needs no drop.
    ///
    /// Needed by script-declared types, which have no Rust type to drop them.
    pub drop_in_place: Option<unsafe fn(*mut u8)>,
    /// For enums, every variant's tag as it is in memory, by the variant's index in the Rust enum (as
    /// [`VariantFieldAccess::variant_index`](crate::VariantFieldAccess::variant_index)): the enum overlay's
    /// `FfiField::VARIANTS` matched by name, since overlays can declare variants in another order. Niche enums included
    /// (an empty tag is the `#[untagged]` variant). Tells the active variant from a value's bytes. Empty for structs.
    pub variant_tags: Box<[&'static VariantBytes]>,
    /// Where the layout came from
    pub source: LayoutSource,
}
