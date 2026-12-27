//! A module for managing namespaces for functions

use crate::function::registry::{AppScriptFunctionRegistry, ScriptSchema};
use ::bevy_reflect::GetTypeRegistration;
use bevy_ecs::{reflect::AppTypeRegistry, world::World};
use bevy_mod_scripting_call::{FunctionGroup, FunctionScope, IntoCallable, RegisteredFunction};
use std::{any::TypeId, borrow::Cow, marker::PhantomData};

/// A convenience builder for registering functions on a type, as members of a namespace (see
/// [`NamespaceBuilder::in_namespace`]) or into a group (see [`NamespaceBuilder::group`])
pub struct NamespaceBuilder<'a, N> {
    /// phantom data to reference the type
    namespace: PhantomData<N>,
    /// Where the functions go
    scope: FunctionScope,
    /// a cached reference to the world
    pub world: &'a mut World,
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
        Self::with_scope(world, FunctionScope::OnType(TypeId::of::<S>()))
    }

    /// Creates a builder registering functions as members of the given script namespace, i.e.
    /// `import_namespace("bms").log_info`. `S` is a marker naming them, which never becomes a script type.
    pub fn in_namespace(world: &'a mut World, namespace: impl Into<Cow<'static, str>>) -> Self {
        Self::with_scope(world, FunctionScope::Namespace(namespace.into()))
    }

    /// Creates a builder registering functions into `group`, named by the marker type `S`: they're on every type the
    /// group applies to, i.e. `Image.load(path)` on every asset type.
    pub fn group(world: &'a mut World, group: FunctionGroup) -> Self {
        if let Err(error) = ScriptSchema::register_group(world, TypeId::of::<S>(), group) {
            bevy_log::error!("could not register a script function group: {error}");
        }
        Self::with_scope(world, FunctionScope::Group(TypeId::of::<S>()))
    }

    fn with_scope(world: &'a mut World, scope: FunctionScope) -> Self {
        world.init_resource::<AppScriptFunctionRegistry>();
        Self {
            namespace: Default::default(),
            scope,
            world,
        }
    }

    /// Registers a function in the namespace
    pub fn register<N, F, M>(&mut self, name: N, function: F) -> &mut Self
    where
        N: Into<Cow<'static, str>>,
        F: IntoCallable<M>,
    {
        let function = RegisteredFunction::new(self.scope.clone(), name, function);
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
        let function = RegisteredFunction::new(self.scope.clone(), name, function)
            .with_docs(docstring)
            .with_arg_names(arg_names);
        self.insert(function)
    }

    /// Registers the function, logs an error if the functions are frozen already
    fn insert(&mut self, function: RegisteredFunction) -> &mut Self {
        if let Err(error) = ScriptSchema::register_function(self.world, function) {
            bevy_log::error!("could not register a script function: {error}");
        }
        self
    }
}
