//! References to values in the world for scripts: what they're rooted in ([`ReflectBase`]), values allocated for
//! scripts ([`ReflectAllocationId`]), and the references scripts keep ([`ReflectReference`]). Reading them in calls lives in
//! `bevy_mod_scripting_call`.

mod allocator;
mod error;
mod reference;
mod root;

pub use allocator::ReflectAllocationId;
pub use error::ReferenceError;
pub use reference::{ReflectReference, type_index_of};
pub use root::ReflectBase;
