//! Where [`TypeTable`](crate::TypeTable)s come from. Each source fills the same table, until it's final
//! ([`Schema::finalize_tables`](crate::Schema::finalize_tables)).
//!
//! | source | types | fields reached |
//! |---|---|---|
//! | [`reflection`] | any type in the `TypeRegistry` | by field index |
//! | [`layouts`] | codegen'd bindings, `bevy_mod_scripting_ffi` overlays | by field index, or by offset on the concrete type |
//! | [`measured`] | reflected structs a value can be built for, part of [`reflection`] | as [`layouts`], Rust only |
//! | [`script`] | script-declared types (script components) | by offset, in a layout computed here |

pub mod layouts;
pub mod measured;
pub mod reflection;
pub mod script;
