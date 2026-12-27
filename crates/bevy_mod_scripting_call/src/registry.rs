//! Registered functions: freely changed while plugins register them, then frozen into [`FunctionId`]s.
//!
//! ```text
//! open:    register / replace / remove by name     FunctionRegistry
//! freeze:  ids assigned, sorted by scope, name      Functions (tables refer to them as Member::Method(id))
//! after:   append only                              Functions::append
//! ```

use crate::{Callable, InteropError, IntoCallable, Signature};
use bevy_mod_scripting_schema::{FunctionId, Member, MemberKey, Schema, TypeIndex};
use bevy_platform::collections::HashMap;
use bevy_reflect::{TypeRegistration, TypeRegistry};
use std::{any::TypeId, borrow::Cow, collections::BTreeMap, fmt, sync::Arc};

/// Where a function lives, the functions its name is looked up among.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FunctionScope {
    /// On a type, called as a method or static function (`v:length()`, `Vec3.new()`)
    OnType(TypeId),
    /// In a [`FunctionGroup`], named by its marker type: on every type the group applies to
    Group(TypeId),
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

/// What a [`FunctionGroup`]'s functions are reached on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Receiver {
    /// A value of the type, as methods: `v:push(x)`
    Value,
    /// The type itself, bound to it: `Vec3.new{..}` is `new(Vec3, {..})`
    Type,
    /// A variant of the enum, bound to it: `Shape.Rect.new{..}` is `new(Shape.Rect, {..})`
    Variant,
}

/// Functions on every type a predicate accepts, like a blanket impl: `Image.load(path)` on every asset type. When
/// frozen, its functions become members of each such type's table, keeping the type's own members.
#[derive(Clone, Debug)]
pub struct FunctionGroup {
    /// Its name, for errors and docs
    pub name: Cow<'static, str>,
    /// What its functions are reached on
    pub receiver: Receiver,
    /// The types it applies to, by their registration. `None` for every type, script-declared ones included (which
    /// have no registration, so no predicate accepts them)
    pub applies_to: Option<fn(&TypeRegistration) -> bool>,
    /// Its documentation
    pub docs: Option<Cow<'static, str>>,
}

impl FunctionGroup {
    /// Whether the group applies to a type with `registration`.
    pub fn accepts(&self, registration: Option<&TypeRegistration>) -> bool {
        match (self.applies_to, registration) {
            (None, _) => true,
            (Some(applies_to), Some(registration)) => applies_to(registration),
            (Some(_), None) => false,
        }
    }
}

/// Functions while they're registered: names can be replaced and removed.
#[derive(Default)]
pub struct FunctionRegistry {
    functions: BTreeMap<FunctionScope, BTreeMap<Cow<'static, str>, RegisteredFunction>>,
    groups: HashMap<TypeId, FunctionGroup>,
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

    /// Registers the [`FunctionGroup`] named by the marker type `marker`, which its functions are registered under
    /// ([`FunctionScope::Group`]). Replaces a group registered under it before.
    pub fn register_group(&mut self, marker: TypeId, group: FunctionGroup) -> &mut Self {
        self.groups.insert(marker, group);
        self
    }

    /// Ends registration: every function is resolved against `schema` and gets its [`FunctionId`], in scope then name
    /// order. Functions on a type become [`Member::Method`]s of its table, over a field of the same name, and under
    /// [`MemberKey::Static`], which then gets the type's variants where vacant. Functions of groups then become members
    /// of every table their group applies to (by its `type_registry` registration), where the type has no member of
    /// that name: [`Member::Method`]s for values, [`Member::Shared`] for types and variants.
    /// Then every table is made final. Functions which can't be resolved are left out, each with its error, as are
    /// names two groups give one type.
    pub fn freeze(
        self,
        schema: &mut Schema,
        type_registry: &TypeRegistry,
    ) -> (Functions, Vec<RegistryError>) {
        let mut frozen = Functions {
            groups: self.groups,
            ..Functions::default()
        };
        let mut errors = Vec::new();
        for function in self.functions.into_values().flat_map(BTreeMap::into_values) {
            if let Err(error) = frozen.push(function, schema) {
                errors.push(error);
            }
        }
        let mut group_functions = Vec::new();
        for (id, function) in frozen.iter() {
            match function.scope {
                FunctionScope::OnType(type_id) => {
                    if let Some(type_index) = schema.type_index_of(type_id) {
                        schema.insert_method(type_index, function.name.clone(), id);
                        let symbol = schema.symbols_mut().intern(function.name.clone());
                        schema.insert_vacant(
                            type_index,
                            MemberKey::Static(symbol),
                            Member::Method(id),
                        );
                    }
                }
                FunctionScope::Group(marker) => match frozen.groups.get(&marker) {
                    Some(group) => group_functions.push((marker, group, function.name.clone(), id)),
                    None => errors.push(RegistryError::NoGroup(function.name.clone())),
                },
                _ => {}
            }
        }
        // on the type, variants come after its own functions and before its groups' functions
        let variants: Vec<(TypeIndex, MemberKey, Member)> = schema
            .type_tables()
            .iter()
            .flat_map(|table| {
                table
                    .members
                    .iter()
                    .filter_map(|(key, member)| match (key, member) {
                        (MemberKey::Name(name), Member::Variant { .. }) => {
                            Some((table.type_index, MemberKey::Static(*name), member.clone()))
                        }
                        _ => None,
                    })
            })
            .collect();
        for (type_index, key, member) in variants {
            schema.insert_vacant(type_index, key, member);
        }
        // which group gave each key, to tell two groups giving one type a name apart from the type's own members
        let mut given_by: HashMap<(TypeIndex, MemberKey), TypeId> = HashMap::default();
        for (marker, group, name, id) in group_functions {
            let symbol = schema.symbols_mut().intern(name.clone());
            let (key, member) = match group.receiver {
                Receiver::Value => (MemberKey::Name(symbol), Member::Method(id)),
                Receiver::Type => (MemberKey::Static(symbol), Member::Shared(id)),
                Receiver::Variant => (MemberKey::VariantStatic(symbol), Member::Shared(id)),
            };
            let applies: Vec<TypeIndex> = schema
                .type_tables()
                .iter()
                .filter(|table| {
                    let registration = table
                        .type_id()
                        .and_then(|type_id| type_registry.get(type_id));
                    group.accepts(registration)
                        && (group.receiver != Receiver::Variant
                            || table
                                .members
                                .iter()
                                .any(|(_, member)| matches!(member, Member::Variant { .. })))
                })
                .map(|table| table.type_index)
                .collect();
            for type_index in applies {
                if schema.insert_vacant(type_index, key, member.clone()) {
                    given_by.insert((type_index, key), marker);
                } else if let Some(other) = given_by.get(&(type_index, key))
                    && let Some(other) = frozen.groups.get(other)
                {
                    errors.push(RegistryError::GroupConflict {
                        name: name.clone(),
                        type_index,
                        groups: [other.name.clone(), group.name.clone()],
                    });
                }
            }
        }
        schema.finalize_tables();
        (frozen, errors)
    }

    /// Every registered function, by scope then name.
    pub fn iter(&self) -> impl Iterator<Item = &RegisteredFunction> {
        self.functions.values().flat_map(BTreeMap::values)
    }

    /// The group named by the marker type `marker`.
    pub fn group(&self, marker: TypeId) -> Option<&FunctionGroup> {
        self.groups.get(&marker)
    }
}

/// An error changing [`Functions`].
#[derive(Debug)]
pub enum RegistryError {
    /// The name is taken: frozen functions are never replaced
    AlreadyRegistered(FunctionId),
    /// More functions than a [`FunctionId`] can number
    TooManyFunctions,
    /// Registered after the functions were frozen: functions are registered while the app is built
    Frozen(Cow<'static, str>),
    /// A function's signature couldn't be resolved against the schema
    Unresolved {
        /// The function
        name: Cow<'static, str>,
        /// Why
        error: InteropError,
    },
    /// A function is in a [`FunctionScope::Group`] no group was registered for
    NoGroup(Cow<'static, str>),
    /// Two groups give one type the same name: the second is left out
    GroupConflict {
        /// The name
        name: Cow<'static, str>,
        /// The type
        type_index: TypeIndex,
        /// The groups, the one kept first
        groups: [Cow<'static, str>; 2],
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
            RegistryError::Frozen(name) => write!(
                f,
                "{name}: registered after the functions were frozen, register functions while building the app"
            ),
            RegistryError::Unresolved { name, error } => write!(f, "{name}: {error}"),
            RegistryError::NoGroup(name) => {
                write!(
                    f,
                    "{name}: registered in a group, but the group wasn't registered"
                )
            }
            RegistryError::GroupConflict {
                name,
                type_index,
                groups: [kept, left_out],
            } => write!(
                f,
                "{name}: the groups `{kept}` and `{left_out}` both give it to the type {type_index:?}, `{left_out}`'s is left out"
            ),
        }
    }
}

impl std::error::Error for RegistryError {}

/// Frozen functions, by [`FunctionId`]. Append only: an id refers to the same function forever.
#[derive(Default, Clone)]
pub struct Functions {
    functions: Vec<RegisteredFunction>,
    ids: HashMap<FunctionScope, HashMap<Cow<'static, str>, FunctionId>>,
    groups: HashMap<TypeId, FunctionGroup>,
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

    /// The function with `id`.
    pub fn get(&self, id: FunctionId) -> Option<&RegisteredFunction> {
        self.functions.get(id.0 as usize)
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

    /// The group named by the marker type `marker`.
    pub fn group(&self, marker: TypeId) -> Option<&FunctionGroup> {
        self.groups.get(&marker)
    }

    /// The group `function` is in, if it's in one.
    pub fn group_of(&self, function: &RegisteredFunction) -> Option<&FunctionGroup> {
        match function.scope {
            FunctionScope::Group(marker) => self.group(marker),
            _ => None,
        }
    }
}
