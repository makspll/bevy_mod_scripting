//! Registered functions: freely changed while plugins register them, then frozen into [`FunctionId`]s.
//!
//! ```text
//! open:    register / replace / remove by name     FunctionRegistry
//! freeze:  ids assigned, sorted by scope, name      Functions (tables refer to them as Member::Method(id))
//! after:   append only                              Functions::append
//! ```

use crate::{CallError, Callable, IntoCallable, Signature};
use bevy_mod_scripting_schema::{FunctionId, Schema};
use bevy_platform::collections::HashMap;
use std::{any::TypeId, borrow::Cow, collections::BTreeMap, fmt, sync::Arc};

/// Where a function lives, the functions its name is looked up among.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FunctionScope {
    /// On a type, called as a method or static function (`v:length()`, `Vec3.new()`)
    OnType(TypeId),
    /// A member of a script namespace (`import_namespace("bms").log_info(..)`)
    Namespace(Cow<'static, str>),
    /// One of the few functions every script has as a global (`import_namespace`)
    Builtin,
}

/// A function, where it's registered and how it's documented.
#[derive(Clone)]
pub struct RegisteredFunction {
    /// Where it's looked up
    pub scope: FunctionScope,
    /// Its name
    pub name: Cow<'static, str>,
    /// The function
    pub callable: Arc<dyn Callable>,
    /// Its signature, as scripts see it
    pub signature: Signature,
    /// Its documentation
    pub docs: Option<Cow<'static, str>>,
}

impl RegisteredFunction {
    /// `function` under `name`, undocumented.
    pub fn new<Marker, F: IntoCallable<Marker>>(
        scope: FunctionScope,
        name: impl Into<Cow<'static, str>>,
        function: F,
    ) -> Self {
        Self {
            scope,
            name: name.into(),
            signature: F::signature(),
            callable: function.into_callable(),
            docs: None,
        }
    }

    /// Sets the documentation.
    pub fn with_docs(mut self, docs: impl Into<Cow<'static, str>>) -> Self {
        self.docs = Some(docs.into());
        self
    }

    /// Names the parameters, by the names of all the Rust parameters in order (injected ones included, they're
    /// skipped). Names past the last parameter are dropped, parameters past the last name stay unnamed.
    pub fn with_arg_names(mut self, arg_names: &[&'static str]) -> Self {
        let script_names = arg_names
            .iter()
            .enumerate()
            .filter(|(position, _)| !self.signature.injected.contains(position))
            .map(|(_, name)| *name);
        for (param, name) in self.signature.params.iter_mut().zip(script_names) {
            param.name = Some(Cow::Borrowed(name));
        }
        self
    }
}

impl fmt::Debug for RegisteredFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}::{}", self.scope, self.name)
    }
}

/// Functions while they're registered: names can be replaced and removed.
#[derive(Default)]
pub struct FunctionRegistry {
    functions: BTreeMap<FunctionScope, BTreeMap<Cow<'static, str>, RegisteredFunction>>,
}

impl FunctionRegistry {
    /// Registers `function` under `name`, undocumented, replacing a function registered there before.
    pub fn register<Marker>(
        &mut self,
        scope: FunctionScope,
        name: impl Into<Cow<'static, str>>,
        function: impl IntoCallable<Marker>,
    ) -> &mut Self {
        self.insert(RegisteredFunction::new(scope, name, function))
    }

    /// Registers `function`, replacing a function registered under its name before.
    pub fn insert(&mut self, function: RegisteredFunction) -> &mut Self {
        self.functions
            .entry(function.scope.clone())
            .or_default()
            .insert(function.name.clone(), function);
        self
    }

    /// Removes the function under `name`.
    pub fn remove(&mut self, scope: &FunctionScope, name: &str) -> Option<RegisteredFunction> {
        self.functions.get_mut(scope)?.remove(name)
    }

    /// Whether a function is registered under `name`.
    pub fn contains(&self, scope: &FunctionScope, name: &str) -> bool {
        self.functions
            .get(scope)
            .is_some_and(|names| names.contains_key(name))
    }

    /// Ends registration: every function is resolved against `schema` and gets its [`FunctionId`], in scope then name
    /// order. Functions on a type become [`Member::Method`](bevy_mod_scripting_schema::Member::Method)s of its table,
    /// over a field of the same name, then every table is made final. Functions which can't be resolved are left out,
    /// each with its error.
    pub fn freeze(self, schema: &mut Schema) -> (Functions, Vec<RegistryError>) {
        let mut frozen = Functions::default();
        let mut errors = Vec::new();
        for function in self.functions.into_values().flat_map(BTreeMap::into_values) {
            if let Err(error) = frozen.push(function, schema) {
                errors.push(error);
            }
        }
        for (id, function) in frozen.iter() {
            if let FunctionScope::OnType(type_id) = function.scope
                && let Some(type_index) = schema.type_index_of(type_id)
            {
                schema.insert_method(type_index, function.name.clone(), id);
            }
        }
        schema.finalize_tables();
        (frozen, errors)
    }

    /// Every registered function, by scope then name.
    pub fn iter(&self) -> impl Iterator<Item = &RegisteredFunction> {
        self.functions.values().flat_map(BTreeMap::values)
    }
}

/// An error changing [`Functions`].
#[derive(Debug)]
pub enum RegistryError {
    /// The name is taken: frozen functions are never replaced
    AlreadyRegistered(FunctionId),
    /// More functions than a [`FunctionId`] can number
    TooManyFunctions,
    /// A function's signature couldn't be resolved against the schema
    Unresolved {
        /// The function
        name: Cow<'static, str>,
        /// Why
        error: CallError,
    },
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
            RegistryError::Unresolved { name, error } => write!(f, "{name}: {error}"),
        }
    }
}

impl std::error::Error for RegistryError {}

/// Frozen functions, by [`FunctionId`]. Append only: an id refers to the same function forever.
#[derive(Default, Clone)]
pub struct Functions {
    functions: Vec<RegisteredFunction>,
    ids: HashMap<FunctionScope, HashMap<Cow<'static, str>, FunctionId>>,
}

impl Functions {
    fn push(
        &mut self,
        function: RegisteredFunction,
        schema: &Schema,
    ) -> Result<FunctionId, RegistryError> {
        function
            .callable
            .resolve(schema)
            .map_err(|error| RegistryError::Unresolved {
                name: function.name.clone(),
                error,
            })?;
        let id = FunctionId(
            u32::try_from(self.functions.len()).map_err(|_| RegistryError::TooManyFunctions)?,
        );
        self.ids
            .entry(function.scope.clone())
            .or_default()
            .insert(function.name.clone(), id);
        self.functions.push(function);
        Ok(id)
    }

    /// Adds a function after the freeze, under a name not taken yet, resolved against `schema`. Tables are final by
    /// then: one on a type is found by [`Functions::id_of`], not as a member of the type.
    pub fn append(
        &mut self,
        function: RegisteredFunction,
        schema: &Schema,
    ) -> Result<FunctionId, RegistryError> {
        if let Some(id) = self.id_of(&function.scope, &function.name) {
            return Err(RegistryError::AlreadyRegistered(id));
        }
        self.push(function, schema)
    }

    /// The function with `id`.
    pub fn get(&self, id: FunctionId) -> Option<&RegisteredFunction> {
        self.functions.get(id.0 as usize)
    }

    /// The id of the function under `name`.
    pub fn id_of(&self, scope: &FunctionScope, name: &str) -> Option<FunctionId> {
        self.ids.get(scope)?.get(name).copied()
    }

    /// The functions in `scope`, by name.
    pub fn in_scope(
        &self,
        scope: &FunctionScope,
    ) -> impl Iterator<Item = (&Cow<'static, str>, FunctionId)> {
        self.ids
            .get(scope)
            .into_iter()
            .flat_map(|names| names.iter().map(|(name, id)| (name, *id)))
    }

    /// Every function, by id.
    pub fn iter(&self) -> impl Iterator<Item = (FunctionId, &RegisteredFunction)> {
        (0u32..).map(FunctionId).zip(&self.functions)
    }
}
