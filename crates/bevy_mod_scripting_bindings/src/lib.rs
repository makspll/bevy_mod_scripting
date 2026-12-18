//! Abstractions to help with creating bindings between bevy and scripting languages.

pub mod builtins;
pub mod callback_runners;
pub mod construct;
pub mod conversions;
pub mod docgen;
pub mod enum_variant;
pub mod error;
pub mod function;
pub mod globals;
pub mod observer;
pub mod query;
pub mod reflection_extensions;
pub mod schedule;
pub mod script_component;
pub mod script_event;
pub mod static_type;
pub mod system_set;
pub mod type_data;
pub mod world_extensions;

pub use bevy_mod_scripting_call::{
    Arg, Args, CallError, Callable, Frame, FromArg, FunctionScope, Functions, Injected,
    IntoCallable, IntoSink, M, R, RegisteredFunction, Rest, ScriptTypeDescriptor, Signature, Sink,
    Union, V, copied_value, with_reflect, with_reflect_mut,
};
pub use bevy_mod_scripting_reference::{
    Reference, ReferenceError, ReflectAllocationId, ReflectBase,
};
pub use bevy_mod_scripting_schema::{ElementKey, MemberKey, Schema, TypeIndex};
pub use bevy_mod_scripting_value::ScriptValue;
pub use bevy_mod_scripting_world::*;
pub use callback_runners::*;
// disabled until ported, see each module
// pub use conversions::*;
// pub use docgen::*;
pub use enum_variant::*;
pub use function::*;
pub use globals::*;
pub use observer::*;
pub use query::*;
pub use reflection_extensions::*;
pub use schedule::*;
pub use script_component::*;
pub use script_event::*;
pub use static_type::*;
pub use system_set::*;
pub use type_data::*;
pub use world_extensions::*;

// Disabled with the `ScriptData` derive, see `conversions::script_data`.
//
// /// Paths the derives of `bevy_mod_scripting_derive` use, which don't depend on what the deriving crate imports.
// #[doc(hidden)]
// pub mod __derive {
//     pub use bevy_reflect::TypeRegistry;
//
//     /// Implemented by every reflected type, and by each type deriving `ScriptData`, so a type doing both doesn't
//     /// compile: "conflicting implementations of trait `ReflectedTypesCannotDeriveScriptData`".
//     ///
//     /// A type is either reflected, which scripts hold references to, or plain data copied across, never both:
//     /// it would be a reference as the field of a component and a copied table as an argument.
//     pub trait ReflectedTypesCannotDeriveScriptData {}
//
//     impl<T: bevy_reflect::PartialReflect + ?Sized> ReflectedTypesCannotDeriveScriptData for T {}
//
//     std::thread_local! {
//         /// The data types whose dependencies are being registered on this thread, see [`register_data_dependencies`]
//         static REGISTERING: std::cell::RefCell<Vec<std::any::TypeId>> = const { std::cell::RefCell::new(Vec::new()) };
//     }
//
//     /// Registers the dependencies of the data type `type_id` with `register`, unless they are being registered
//     /// already further up, so a data type holding itself, i.e. a tree, doesn't recurse forever.
//     pub fn register_data_dependencies(type_id: std::any::TypeId, register: impl FnOnce()) {
//         let first = REGISTERING.with_borrow_mut(|registering| {
//             let first = !registering.contains(&type_id);
//             if first {
//                 registering.push(type_id);
//             }
//             first
//         });
//         if first {
//             register();
//             REGISTERING.with_borrow_mut(|registering| registering.retain(|id| *id != type_id));
//         }
//     }
// }
