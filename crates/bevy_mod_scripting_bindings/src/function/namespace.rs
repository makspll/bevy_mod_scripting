//! A module for managing namespaces for functions

use crate::{
    NamespaceMembers, Reference, StaticTypeRef,
    function::registry::{AppScriptFunctionRegistry, ScriptSchema},
};
use ::bevy_reflect::GetTypeRegistration;
use bevy_ecs::{reflect::AppTypeRegistry, world::World};
use bevy_mod_scripting_call::{FunctionScope, IntoCallable, RegisteredFunction};
use std::{any::TypeId, borrow::Cow, marker::PhantomData};

/// The scope of functions shared by all references, i.e. `eq` or `display`.
///
/// Functions on a reference's own type take priority over these.
pub fn all_references() -> FunctionScope {
    FunctionScope::OnType(TypeId::of::<Reference>())
}

/// The scope of functions shared by all types, i.e. the `new` constructor.
pub fn all_types() -> FunctionScope {
    FunctionScope::OnType(TypeId::of::<StaticTypeRef>())
}

/// The scope of functions shared by all enum variants.
pub fn all_variants() -> FunctionScope {
    FunctionScope::OnType(TypeId::of::<crate::EnumVariantRef>())
}

/// A convenience builder for registering functions on a type, or as members of a namespace (see [`NamespaceBuilder::in_namespace`])
pub struct NamespaceBuilder<'a, N> {
    /// phantom data to reference the type
    namespace: PhantomData<N>,
    /// The script namespace functions are registered into as members, instead of on the type, see [`NamespaceMembers`]
    members_of: Option<Cow<'static, str>>,
    /// a cached reference to the world
    pub world: &'a mut World,
}

impl<'a> NamespaceBuilder<'a, NamespaceMembers> {
    /// Creates a builder registering functions as members of the given script namespace, i.e. `import_namespace("bms").log_info`.
    pub fn in_namespace(world: &'a mut World, namespace: impl Into<Cow<'static, str>>) -> Self {
        let mut builder = Self::new_unregistered(world);
        builder.members_of = Some(namespace.into());
        builder
    }
}

#[profiling::all_functions]
impl<'a, S: 'static> NamespaceBuilder<'a, S> {
    /// Creates a new `NamespaceBuilder` that will register functions on the given type
    /// It will also register the type itself in the type registry.
    pub fn new(world: &'a mut World) -> Self
    where
        S: GetTypeRegistration,
    {
        {
            let registry = world.get_resource_or_init::<AppTypeRegistry>();
            let mut registry = registry.write();
            registry.register::<S>();
        }
        Self::new_unregistered(world)
    }

    /// Prefer using the `register` method on the `NamespaceBuilder` instead
    pub fn new_unregistered(world: &'a mut World) -> Self {
        world.init_resource::<AppScriptFunctionRegistry>();
        Self {
            namespace: Default::default(),
            members_of: None,
            world,
        }
    }

    /// The scope functions are registered in
    fn scope(&self) -> FunctionScope {
        match &self.members_of {
            Some(namespace) => FunctionScope::Namespace(namespace.clone()),
            None => FunctionScope::OnType(TypeId::of::<S>()),
        }
    }

    /// Registers a function in the namespace
    pub fn register<N, F, M>(&mut self, name: N, function: F) -> &mut Self
    where
        N: Into<Cow<'static, str>>,
        F: IntoCallable<M>,
    {
        let function = RegisteredFunction::new(self.scope(), name, function);
        self.insert(function)
    }

    /// Registers a function in the namespace with a docstring
    pub fn register_documented<N, F, M>(
        &mut self,
        name: N,
        function: F,
        docstring: &'static str,
        arg_names: &'static [&'static str],
    ) -> &mut Self
    where
        N: Into<Cow<'static, str>>,
        F: IntoCallable<M>,
    {
        let function = RegisteredFunction::new(self.scope(), name, function)
            .with_docs(docstring)
            .with_arg_names(arg_names);
        self.insert(function)
    }

    /// Registers the function, or appends it if the registry is frozen already
    fn insert(&mut self, function: RegisteredFunction) -> &mut Self {
        if let Err(error) = ScriptSchema::register_function(self.world, function) {
            bevy_log::error!("could not register a script function: {error}");
        }
        self
    }
}
