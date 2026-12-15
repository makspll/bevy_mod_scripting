//! Registered functions: freely changed while plugins register them, then frozen into [`FunctionId`]s.
//!
//! ```text
//! open:    register / replace / remove by name     FunctionRegistry
//! freeze:  ids assigned, sorted by namespace, name  Functions (tables refer to them as Member::Method(id))
//! after:   append only                              Functions::append
//! ```

use crate::{Callable, IntoCallable};
use bevy_mod_scripting_schema::FunctionId;
use bevy_platform::collections::HashMap;
use std::{any::TypeId, borrow::Cow, collections::BTreeMap, fmt, sync::Arc};

/// The functions a name is looked up among.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Namespace {
    /// Free functions
    Global,
    /// The functions of one type, called as methods or static functions
    OnType(TypeId),
}

/// A function and where it's registered.
#[derive(Clone)]
pub struct RegisteredFunction {
    /// Where it's looked up
    pub namespace: Namespace,
    /// Its name
    pub name: Cow<'static, str>,
    /// The function
    pub callable: Arc<dyn Callable>,
}

impl fmt::Debug for RegisteredFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}::{}", self.namespace, self.name)
    }
}

/// Functions while they're registered: names can be replaced and removed.
#[derive(Default)]
pub struct FunctionRegistry {
    functions: BTreeMap<Namespace, BTreeMap<Cow<'static, str>, Arc<dyn Callable>>>,
}

impl FunctionRegistry {
    /// Registers `function` under `name`, replacing a function registered there before.
    pub fn register<Marker>(
        &mut self,
        namespace: Namespace,
        name: impl Into<Cow<'static, str>>,
        function: impl IntoCallable<Marker>,
    ) -> &mut Self {
        self.functions
            .entry(namespace)
            .or_default()
            .insert(name.into(), function.into_callable());
        self
    }

    /// Removes the function under `name`.
    pub fn remove(&mut self, namespace: Namespace, name: &str) -> Option<Arc<dyn Callable>> {
        self.functions.get_mut(&namespace)?.remove(name)
    }

    /// Whether a function is registered under `name`.
    pub fn contains(&self, namespace: Namespace, name: &str) -> bool {
        self.functions
            .get(&namespace)
            .is_some_and(|names| names.contains_key(name))
    }

    /// Ends registration: every function gets its [`FunctionId`], in namespace then name order.
    pub fn freeze(self) -> Result<Functions, RegistryError> {
        let mut frozen = Functions::default();
        for (namespace, names) in self.functions {
            for (name, callable) in names {
                frozen
                    .push(namespace, name, callable)
                    .ok_or(RegistryError::TooManyFunctions)?;
            }
        }
        Ok(frozen)
    }
}

/// An error changing [`Functions`].
#[derive(Debug, PartialEq, Eq)]
pub enum RegistryError {
    /// The name is taken: frozen functions are never replaced
    AlreadyRegistered(FunctionId),
    /// More functions than a [`FunctionId`] can number
    TooManyFunctions,
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegistryError::AlreadyRegistered(id) => {
                write!(
                    f,
                    "a function is already registered under this name: {id:?}"
                )
            }
            RegistryError::TooManyFunctions => f.write_str("too many functions"),
        }
    }
}

impl std::error::Error for RegistryError {}

/// Frozen functions, by [`FunctionId`]. Append only: an id refers to the same function forever.
#[derive(Default)]
pub struct Functions {
    functions: Vec<RegisteredFunction>,
    ids: HashMap<Namespace, HashMap<Cow<'static, str>, FunctionId>>,
}

impl Functions {
    fn push(
        &mut self,
        namespace: Namespace,
        name: Cow<'static, str>,
        callable: Arc<dyn Callable>,
    ) -> Option<FunctionId> {
        let id = FunctionId(u32::try_from(self.functions.len()).ok()?);
        self.ids
            .entry(namespace)
            .or_default()
            .insert(name.clone(), id);
        self.functions.push(RegisteredFunction {
            namespace,
            name,
            callable,
        });
        Some(id)
    }

    /// Adds a function after the freeze, under a name not taken yet.
    pub fn append<Marker>(
        &mut self,
        namespace: Namespace,
        name: impl Into<Cow<'static, str>>,
        function: impl IntoCallable<Marker>,
    ) -> Result<FunctionId, RegistryError> {
        let name = name.into();
        if let Some(id) = self.id_of(namespace, &name) {
            return Err(RegistryError::AlreadyRegistered(id));
        }
        self.push(namespace, name, function.into_callable())
            .ok_or(RegistryError::TooManyFunctions)
    }

    /// The function with `id`.
    pub fn get(&self, id: FunctionId) -> Option<&RegisteredFunction> {
        self.functions.get(id.0 as usize)
    }

    /// The id of the function under `name`.
    pub fn id_of(&self, namespace: Namespace, name: &str) -> Option<FunctionId> {
        self.ids.get(&namespace)?.get(name).copied()
    }

    /// Every function, by id.
    pub fn iter(&self) -> impl Iterator<Item = (FunctionId, &RegisteredFunction)> {
        (0u32..).map(FunctionId).zip(&self.functions)
    }
}
