//! Tables for types declared by scripts, i.e. script components:
//!
//! ```lua
//! local Health = world.register_new_component("script.game", "Health", { current = "f32", max = "f32" })
//! ```
//!
//! The fields are laid out in raw bytes (a [`TypeLayout`](crate::TypeLayout) computed here, with a `drop_in_place`
//! dropping each field), so they are reached by offset like native types, and the component can be registered with
//! Bevy as a component of that layout.
//!
//! Open decisions:
//! - which field types are allowed (types with a known layout and drop only, or any registered type in a boxed slot)
//! - whether this crate builds the `ComponentDescriptor`, or only the layout for `bevy_mod_scripting_world` to register
//! - whether declared types get a synthetic `TypeInfo` in the `TypeRegistry` (serialization, inspectors)

use crate::{Symbol, TypeIndex};

/// A type as a script declares it: its name and its fields, in declaration order.
#[derive(Clone, Debug)]
pub struct ScriptTypeDeclaration {
    /// The type's name
    pub name: Symbol,
    /// Each field's name and type
    pub fields: Vec<(Symbol, TypeIndex)>,
}
