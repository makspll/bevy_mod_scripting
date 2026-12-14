//! Offsets for types whose layout is known at compile time: `offset_of!` from the bindings codegen, and the
//! `bevy_mod_scripting_ffi` overlays.
//!
//! Adds [`FieldAccess::offset_in_type`](crate::FieldAccess::offset_in_type) and the [`TypeLayout`](crate::TypeLayout) to
//! the type's [`reflection`](super::reflection) table; the field indices stay, for reflected values of the type.
//!
//! Enum fields get offsets and variant tags from the overlays only: `offset_of!` can't name enum fields on stable, and
//! the tag encoding (width, niches) is what the overlays probe. Enums the overlays can't describe (e.g. niches with
//! several data variants) keep reflection.
