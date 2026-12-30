//! Abstractions to help with creating bindings between bevy and scripting languages.

pub mod builtins;
pub mod callback_runners;
pub mod construct;
pub mod conversions;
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
    Arg, ArgFunction, ArgTable, ArgVisitor, Args, Bound, CallParam, Callable, DataField, DataInfo,
    DataStructure, EnumVariantRef, Frame, FromArg, FunctionError, FunctionGroup, FunctionScope,
    Functions, Injected, InteropError, IntoCallable, IntoSink, ListSink, LocationContext, M,
    MapSink, Param, R, Receiver, RegisteredFunction, Reprs, Rest, ScriptTypeDescriptor, Signature,
    Sink, SinkFill, Union, UnionV, V, call_bound, copied_value, nothing_to_resolve, with_reflect,
    with_reflect_mut,
};
pub use bevy_mod_scripting_reference::{
    ReferenceError, ReflectAllocationId, ReflectBase, ReflectReference,
};
pub use bevy_mod_scripting_schema::{ElementKey, FunctionId, MemberKey, Schema, Symbol, TypeIndex};
pub use bevy_mod_scripting_value::{ScriptValue, ScriptValueArgs};
pub use bevy_mod_scripting_world::*;
pub use callback_runners::*;
pub use conversions::by_name::ByName;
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

/// Paths the derives of `bevy_mod_scripting_derive` use, which don't depend on what the deriving crate imports.
pub use bevy_mod_scripting_derive::{ScriptData, ScriptType};

#[doc(hidden)]
pub mod __derive {
    pub use bevy_reflect::TypeRegistration;

    /// Implemented by every reflected type, and by each type deriving `ScriptData`, so a type doing both doesn't
    /// compile: "conflicting implementations of trait `ReflectedTypesCannotDeriveScriptData`".
    ///
    /// A type is either reflected, which scripts hold references to, or plain data copied across, never both:
    /// it would be a reference as the field of a component and a copied table as an argument.
    pub trait ReflectedTypesCannotDeriveScriptData {}

    impl<T: bevy_reflect::PartialReflect + ?Sized> ReflectedTypesCannotDeriveScriptData for T {}
}
