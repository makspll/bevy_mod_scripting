//! The type catalogue: the Rust types scripts import, by namespace, built once at the freeze.
//!
//! Components registered by scripts aren't in it, they are read from the [`crate::ScriptComponentRegistry`] when
//! imported.

use std::sync::Arc;

use bevy_ecs::resource::Resource;
use bevy_mod_scripting_schema::{Schema, TypeIndex};
use bevy_platform::collections::HashMap;
use bevy_reflect::{TypeRegistration, TypeRegistry};

use crate::type_namespace;

/// Which types scripts can import, see [`crate::CoreScriptGlobalsPlugin::filter`]. Every type without it.
#[derive(Resource, Clone, Copy)]
pub struct ScriptTypeFilter(pub fn(&TypeRegistration) -> bool);

/// The Rust types scripts import, by namespace and short name, see [`crate::ScriptSchema::types`].
#[derive(Default)]
pub struct ScriptTypeCatalogue {
    by_namespace: HashMap<Arc<str>, HashMap<Arc<str>, TypeIndex>>,
}

impl ScriptTypeCatalogue {
    /// Indexes the registered types accepted by `filter` which have a table in `schema`. Types sharing a short name
    /// within a namespace resolve to the first one registered.
    pub fn build(
        schema: &Schema,
        type_registry: &TypeRegistry,
        filter: fn(&TypeRegistration) -> bool,
    ) -> Self {
        let mut catalogue = Self::default();
        for registration in type_registry.iter().filter(|r| filter(r)) {
            // types without a table can't be used by scripts
            let Some(type_index) = schema.type_index_of(registration.type_id()) else {
                continue;
            };
            catalogue
                .by_namespace
                .entry(type_namespace(registration).into())
                .or_default()
                .entry(
                    registration
                        .type_info()
                        .type_path_table()
                        .short_path()
                        .into(),
                )
                .or_insert(type_index);
        }
        catalogue
    }

    /// The names of all namespaces with at least one type, in no particular order
    pub fn namespaces(&self) -> impl Iterator<Item = &str> {
        self.by_namespace.keys().map(|n| n.as_ref())
    }

    /// The types of the given namespace, by short name
    pub fn types_in(&self, namespace: &str) -> impl Iterator<Item = (&str, TypeIndex)> {
        self.by_namespace
            .get(namespace)
            .into_iter()
            .flatten()
            .map(|(name, type_index)| (name.as_ref(), *type_index))
    }
}

/// Namespaces among `namespaces` with names close to `requested`, closest first, for error messages.
pub fn similar_namespaces<'a>(
    requested: &str,
    namespaces: impl Iterator<Item = &'a str>,
) -> Vec<String> {
    let all = namespaces.collect::<std::collections::BTreeSet<_>>();
    let mut scored = all
        .into_iter()
        .filter(|n| !n.is_empty())
        .filter_map(|n| {
            let distance = edit_distance(requested, n);
            // close in spelling, or one contains the other (i.e. `transform` and `bevy_transform`)
            let related = !requested.is_empty() && (n.contains(requested) || requested.contains(n));
            (distance <= 3.max(requested.len() / 3) || related).then_some((distance, n))
        })
        .collect::<Vec<_>>();
    scored.sort();
    scored
        .into_iter()
        .take(3)
        .map(|(_, n)| n.to_owned())
        .collect()
}

/// The Levenshtein distance between two strings.
fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut current = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let substitution = previous[j] + usize::from(ca != *cb);
            current.push(substitution.min(previous[j + 1] + 1).min(current[j] + 1));
        }
        previous = current;
    }
    previous[b.len()]
}
