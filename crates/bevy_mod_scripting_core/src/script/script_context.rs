use std::{
    hash::Hash,
    sync::{Arc, Weak},
};

use bevy_mod_scripting_script::ScriptAttachment;
use parking_lot::{Mutex, RwLock};

use super::*;
use crate::IntoScriptPluginParams;

/// Determines how contexts are grouped by manipulating the context key.
pub trait ContextKeySelector: Send + Sync + std::fmt::Debug + 'static {
    /// The given context key represents a possible script, entity that
    /// is requesting a context.
    ///
    /// This selector returns
    ///  - `None` when the given `context_key` is not relevant to its policy, or
    ///  - `Some(selected_key)` when the appropriate key has been determined.
    fn select(&self, context_key: &ScriptAttachment) -> Option<ContextKey>;
}

impl<F: Fn(&ScriptAttachment) -> Option<ContextKey> + Send + Sync + std::fmt::Debug + 'static>
    ContextKeySelector for F
{
    fn select(&self, context_key: &ScriptAttachment) -> Option<ContextKey> {
        (self)(context_key)
    }
}

/// A rule for context selection.
///
/// Maps a `ContextKey` to a `Option<ContextKey>`.
///
/// If the rule is not applicable, it returns `None`.
///
/// If the rule is applicable, it returns an equivalent or "susbset" `ContextKey` that represents the
/// context assignment
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ContextRule {
    /// If entity-script pair exists, return only that.
    EntityScript,
    /// If entity exists, return only that.
    Entity,
    /// If script exists, return only that.
    Script,
    /// Check nothing; return empty context key.
    Shared,
}

impl ContextKeySelector for ContextRule {
    /// Depending on the enum variant, executes that rule.
    fn select(&self, context_key: &ScriptAttachment) -> Option<ContextKey> {
        // extract the components from the input, i.e. entity, script, fill with None if not present
        let context_key: ContextKey = context_key.clone().into();

        match self {
            ContextRule::Entity => context_key.entity.map(|e| ContextKey {
                entity: Some(e),
                script: None,
            }),
            ContextRule::Script => context_key.script.map(|h| ContextKey {
                entity: None,
                script: Some(h),
            }),
            ContextRule::EntityScript => {
                context_key
                    .entity
                    .zip(context_key.script)
                    .map(|(entity, script)| ContextKey {
                        entity: Some(entity),
                        script: Some(script),
                    })
            }
            ContextRule::Shared => Some(ContextKey::default()),
        }
    }
}

/// This is a configurable context policy based on priority.
#[derive(Debug)]
pub struct ContextPolicy {
    /// The rules in order of priority.
    pub priorities: Vec<Arc<dyn ContextKeySelector>>,
}

impl Clone for ContextPolicy {
    fn clone(&self) -> Self {
        Self {
            priorities: self.priorities.to_vec(),
        }
    }
}

/// Returns a default context policy. i.e. `[ContextPolicy::per_entity_and_script]`.
impl Default for ContextPolicy {
    fn default() -> Self {
        ContextPolicy::per_entity_and_script()
    }
}

impl ContextPolicy {
    /// Return which rule is used for context_key.
    pub fn which_rule(&self, context_key: &ScriptAttachment) -> Option<&dyn ContextKeySelector> {
        self.priorities
            .iter()
            .find_map(|rule| rule.select(context_key).is_some().then_some(rule.as_ref()))
    }

    /// Use a shared script context.
    pub fn shared() -> Self {
        ContextPolicy {
            priorities: vec![Arc::new(ContextRule::Shared)],
        }
    }

    /// Use one script context per entity or a shared context.
    ///
    /// For example, given:
    /// - `script_id: Some("script1")`
    /// - `entity: Some(1)`
    ///
    ///
    /// The context key will purely use the entity, resulting in a context key
    /// of `ContextKey { entity: Some(1) }`.
    ///
    /// resulting in each entity having its own context regardless of the script id.
    ///
    /// static scripts will get their own context per script asset.
    ///
    /// The default is then to use a shared context for no matches
    pub fn per_entity() -> Self {
        ContextPolicy {
            priorities: vec![
                Arc::new(ContextRule::Entity),
                Arc::new(ContextRule::Script),
                Arc::new(ContextRule::Shared),
            ],
        }
    }

    /// Use one script context per script or a shared context.
    ///
    /// For example, given:
    /// - `script_id: Some("script1")`
    /// - `entity: Some(1)`
    ///
    /// The context key will purely use the script, resulting in a context key
    /// of `ContextKey { script: Some("script1") }`.
    ///
    /// resulting in each script having its own context regardless of the entity.
    ///
    /// If no script is given it will be the default, i.e. shared context.
    pub fn per_script() -> Self {
        ContextPolicy {
            priorities: vec![Arc::new(ContextRule::Script), Arc::new(ContextRule::Shared)],
        }
    }

    /// Use one script context per entity-script, or a script context, or a shared context.
    ///
    /// For example, given:
    /// - `script_id: Some("script1")`
    /// - `entity: Some(1)`
    ///
    /// The context key will use the entity-script pair, resulting in a context key
    /// of `ContextKey { entity: Some(1), script: Some("script1") }`.
    ///
    /// resulting in each entity-script combination having its own context.
    ///
    /// If no entity-script pair is given it will be the default, i.e. shared context.
    pub fn per_entity_and_script() -> Self {
        ContextPolicy {
            priorities: vec![
                Arc::new(ContextRule::EntityScript),
                Arc::new(ContextRule::Script),
                Arc::new(ContextRule::Shared),
            ],
        }
    }
}

impl ContextKeySelector for ContextPolicy {
    fn select(&self, context_key: &ScriptAttachment) -> Option<ContextKey> {
        self.priorities
            .iter()
            .find_map(|priority| priority.select(context_key))
    }
}

#[derive(Default)]
struct ContextEntry<P: IntoScriptPluginParams> {
    residents: IndexSet<ScriptAttachment>,
    context: Context<P>,
}

#[derive(Default)]
/// Stores contexts as defined by scripting plugins, in various stages of their lifecycle.
pub enum Context<P: IntoScriptPluginParams> {
    /// A loaded context, ready to receive callbacks
    LoadedAndActive(Arc<Mutex<P::C>>),
    /// A context currently being loaded, not available for callbacks.
    #[default]
    Loading,
    /// The script failed to load, so there is no context. Attaching it again or modifying its asset loads it again.
    LoadFailed,
    /// A context currently being unloaded as the last attachment contained within it has been detached. Not available for callbacks.
    Unloading(Arc<Mutex<P::C>>),
    /// A context currently being re-loaded due to a modification to its asset, not available for callbacks.
    Reloading(Arc<Mutex<P::C>>),
}

impl<P: IntoScriptPluginParams> From<Arc<Mutex<P::C>>> for Context<P> {
    fn from(val: Arc<Mutex<P::C>>) -> Self {
        Context::LoadedAndActive(val)
    }
}

impl<P: IntoScriptPluginParams> std::fmt::Debug for Context<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LoadedAndActive { .. } => f.debug_struct("LoadedAndActive").finish(),
            Self::Loading => write!(f, "Loading"),
            Self::LoadFailed => write!(f, "LoadFailed"),
            Self::Unloading { .. } => f.debug_struct("Unloading").finish(),
            Self::Reloading { .. } => f.debug_struct("Reloading").finish(),
        }
    }
}

impl<P: IntoScriptPluginParams> std::fmt::Display for Context<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Context::LoadedAndActive { .. } => f.write_str("Loaded"),
            Context::Loading => f.write_str("Loading"),
            Context::LoadFailed => f.write_str("Failed to load"),
            Context::Unloading { .. } => f.write_str("Unloading"),
            Context::Reloading { .. } => f.write_str("Reloading"),
        }
    }
}

impl<P: IntoScriptPluginParams> Context<P> {
    /// Returns `Some(Arc<Mutex<P::C>>)` stored, only if the context is [`Context::LoadedAndActive`]
    pub fn as_loaded(&self) -> Option<&Arc<Mutex<P::C>>> {
        match self {
            Context::LoadedAndActive(context) => Some(context),
            _ => None,
        }
    }

    /// Returns true if the context is an instance of [`Context::Loading`] or [`Context::Reloading`]
    pub fn is_loading_or_reloading(&self) -> bool {
        matches!(self, Context::Loading | Context::Reloading(_))
    }

    /// Returns an available context if the state contains any
    pub fn as_available_context(&self) -> Option<&Arc<Mutex<P::C>>> {
        match self {
            Context::LoadedAndActive(mutex)
            | Context::Unloading(mutex)
            | Context::Reloading(mutex) => Some(mutex),
            Context::Loading | Context::LoadFailed => None,
        }
    }
}

impl<P: IntoScriptPluginParams> Clone for Context<P> {
    fn clone(&self) -> Self {
        match self {
            Self::LoadedAndActive(context) => Self::LoadedAndActive(context.clone()),
            Self::Loading => Self::Loading,
            Self::LoadFailed => Self::LoadFailed,
            Self::Unloading(context) => Self::Unloading(context.clone()),
            Self::Reloading(context) => Self::Reloading(context.clone()),
        }
    }
}

#[derive(Resource)]
/// Keeps track of script contexts and enforces the context selection policy.
pub struct ScriptContexts<P: IntoScriptPluginParams>(Arc<RwLock<ScriptContextInner<P>>>);

impl<P: IntoScriptPluginParams> ScriptContexts<P> {
    /// Construct a new ScriptContext with the given policy.
    pub fn new(policy: ContextPolicy) -> Self {
        Self(Arc::new(RwLock::new(ScriptContextInner::new(policy))))
    }

    /// Read the inner data with a read lock.
    pub fn read(&self) -> parking_lot::RwLockReadGuard<'_, ScriptContextInner<P>> {
        self.0.read()
    }

    /// Write to the inner data with a write lock.
    pub fn write(&self) -> parking_lot::RwLockWriteGuard<'_, ScriptContextInner<P>> {
        self.0.write()
    }

    /// A handle for contexts to find each other with, which doesn't keep them alive.
    pub fn downgrade(&self) -> WeakScriptContexts<P> {
        WeakScriptContexts(Arc::downgrade(&self.0))
    }
}

/// [`ScriptContexts`] which may be gone, see [`ScriptContexts::downgrade`].
pub struct WeakScriptContexts<P: IntoScriptPluginParams>(Weak<RwLock<ScriptContextInner<P>>>);

impl<P: IntoScriptPluginParams> WeakScriptContexts<P> {
    /// The contexts, unless their app is gone.
    pub fn upgrade(&self) -> Option<ScriptContexts<P>> {
        self.0.upgrade().map(ScriptContexts)
    }
}

impl<P: IntoScriptPluginParams> Clone for ScriptContexts<P> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<P: IntoScriptPluginParams> Default for ScriptContexts<P> {
    fn default() -> Self {
        Self::new(ContextPolicy::default())
    }
}

/// Inner data carried by the Arc proxy in ScriptContext
pub struct ScriptContextInner<P: IntoScriptPluginParams> {
    /// script contexts and the counts of how many scripts are associated with them.
    map: IndexMap<ContextKey, ContextEntry<P>>,
    /// The policy used to determine the context key.
    pub policy: ContextPolicy,
}

impl<P: IntoScriptPluginParams> ScriptContextInner<P> {
    /// Construct a new ScriptContext with the given policy.
    pub fn new(policy: ContextPolicy) -> Self {
        Self {
            map: IndexMap::default(),
            policy,
        }
    }

    fn get_entry(&self, context_key: &ScriptAttachment) -> Option<&ContextEntry<P>> {
        self.policy
            .select(context_key)
            .and_then(|key| self.map.get(&key))
    }

    fn get_entry_mut(&mut self, context_key: &ScriptAttachment) -> Option<&mut ContextEntry<P>> {
        self.policy
            .select(context_key)
            .and_then(|key| self.map.get_mut(&key))
    }

    /// Get the context containing the attachment.
    /// This is a weaker assertion than `get_resident`.
    /// as it will return the context even if the attachment is not resident in it.
    /// for example if sharing contexts and the attachment is not the first to create the context.
    pub fn get_context(&self, context_key: &ScriptAttachment) -> Option<Context<P>> {
        self.get_entry(context_key)
            .map(|entry| entry.context.clone())
    }

    /// Replaces context associated with the given attachment, with the provided context if it exists.
    /// This will also replace the context even if the attachment is not resident in it.
    pub fn replace_context(
        &mut self,
        context_key: &ScriptAttachment,
        replace_with: Context<P>,
    ) -> Option<Context<P>> {
        self.get_entry_mut(context_key)
            .map(|entry| std::mem::replace(&mut entry.context, replace_with))
    }

    /// Gets the context containing the attachment only if it is resident.
    /// i.e. if `contains` would return true.
    pub fn get_if_resident(&self, context_key: &ScriptAttachment) -> Option<Context<P>> {
        self.get_entry(context_key).and_then(|entry| {
            if entry.residents.contains(context_key) {
                Some(entry.context.clone())
            } else {
                None
            }
        })
    }

    /// Insert a context.
    ///
    /// If the context cannot be inserted, it is returned as an `Err`.
    ///
    /// If a context already exists at this key, it will be replaced, and a resident added
    ///
    /// The attachment is also inserted as resident into the context.
    pub fn insert(
        &mut self,
        context_key: ScriptAttachment,
        context: Context<P>,
    ) -> Result<(), (ScriptAttachment, Context<P>)> {
        match self.policy.select(&context_key) {
            Some(key) => {
                let entry = self
                    .map
                    .entry(key.clone())
                    .and_modify(|c| c.context = context.clone())
                    .or_insert_with(|| ContextEntry {
                        residents: IndexSet::from_iter([context_key.clone()]),
                        context,
                    });

                entry.residents.insert(context_key.clone());

                Ok(())
            }
            None => Err((context_key, context)),
        }
    }

    /// Marks the context as loaded and active, if a context is available (i.e. not `Loading` state currently)
    pub fn mark_active_if_not_loading<'a>(
        &mut self,
        context_key: &'a ScriptAttachment,
    ) -> Result<(), &'a ScriptAttachment> {
        if let Some(entry) = self.get_entry_mut(context_key)
            && let Some(ctxt) = entry.context.as_available_context()
        {
            entry.context = Context::LoadedAndActive(ctxt.clone());
            return Ok(());
        }
        Err(context_key)
    }

    /// Mark a context as resident.
    /// This needs to be called when a script is added to a context.
    ///
    /// Returns true if the context was inserted as a resident, false if it was already present.
    /// Errors if no matching context is found for the given attachment.
    pub fn insert_resident(
        &mut self,
        context_key: ScriptAttachment,
    ) -> Result<bool, ScriptAttachment> {
        if let Some(entry) = self.get_entry_mut(&context_key) {
            Ok(entry.residents.insert(context_key))
        } else {
            Err(context_key)
        }
    }

    /// Remove a resident context.
    /// This needs to be called when a script is deleted.
    pub fn remove_resident(&mut self, context_key: &ScriptAttachment) {
        if let Some(entry) = self.get_entry_mut(context_key) {
            entry.residents.swap_remove(context_key);
        }
    }

    /// Iterates through all context & corresponding script attachment pairs.
    pub fn all_residents(
        &self,
    ) -> impl Iterator<Item = (ScriptAttachment, Context<P>)> + use<'_, P> {
        self.map.values().flat_map(|entry| {
            entry
                .residents
                .iter()
                .map(move |resident| (resident.clone(), entry.context.clone()))
        })
    }

    /// Returns the count of residents as would be returned by [`Self::all_residents`]
    pub fn all_residents_len(&self) -> usize {
        self.map.values().map(|entry| entry.residents.len()).sum()
    }

    /// Retrieves the first resident from each context.
    ///
    /// For example if using a single global context, and with 2 scripts:
    /// `script1` and `script2`
    /// this will return:
    /// `(&context_key, &script1)`
    pub fn first_resident_from_each_context(
        &self,
    ) -> impl Iterator<Item = (ScriptAttachment, Context<P>)> + use<'_, P> {
        self.map.values().filter_map(|entry| {
            entry
                .residents
                .iter()
                .next()
                .map(|resident| (resident.clone(), entry.context.clone()))
        })
    }

    /// Iterates over the residents living in the same script context as the one mapped to by the context policy input
    pub fn residents(
        &self,
        context_key: &ScriptAttachment,
    ) -> impl Iterator<Item = (ScriptAttachment, Context<P>)> + use<'_, P> {
        self.get_entry(context_key).into_iter().flat_map(|entry| {
            entry
                .residents
                .iter()
                .map(move |resident| (resident.clone(), entry.context.clone()))
        })
    }

    /// Returns the number of residents in the context shared by the given attachment.
    pub fn residents_len(&self, context_key: &ScriptAttachment) -> usize {
        self.get_entry(context_key)
            .map_or(0, |entry| entry.residents.len())
    }

    /// Returns true if a context contains this given attachment, note this is
    /// different to `get` which returns true if the context simply exists.
    /// i.e. `contains` checks if the attachment is resident in the context.
    pub fn contains(&self, context_key: &ScriptAttachment) -> bool {
        self.get_entry(context_key)
            .is_some_and(|entry| entry.residents.contains(context_key))
    }

    /// Remove a context.
    ///
    /// Returns context if removed.
    pub fn remove(&mut self, context_key: &ScriptAttachment) -> Option<Context<P>> {
        self.policy
            .select(context_key)
            .and_then(|key| self.map.swap_remove(&key).map(|entry| entry.context))
    }
}

/// Use one script context per entity and script by default; see
/// [`ContextPolicy::per_entity_and_script`].
impl<P: IntoScriptPluginParams> Default for ScriptContextInner<P> {
    fn default() -> Self {
        Self {
            map: IndexMap::default(),
            policy: ContextPolicy::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::config::{GetPluginThreadConfig, ScriptingPluginConfiguration};
    use bevy_app::{App, Plugin};
    use bevy_mod_scripting_bindings::ScriptValue;
    use test_utils::make_test_plugin;

    use super::*;

    make_test_plugin!(crate);

    #[test]
    fn test_insertion_per_script_policy() {
        let policy = ContextPolicy::per_script();

        let script_context = ScriptContexts::<TestPlugin>::new(policy.clone());
        let mut script_context = script_context.write();
        let context_key =
            ScriptAttachment::EntityScript(Entity::from_raw_u32(1u32).unwrap(), Handle::default());
        let context_key2 =
            ScriptAttachment::EntityScript(Entity::from_raw_u32(2u32).unwrap(), Handle::default());
        assert_eq!(policy.select(&context_key), policy.select(&context_key2));

        script_context
            .insert(
                context_key.clone(),
                Context::LoadedAndActive(Arc::new(Mutex::new(TestContext::default()))),
            )
            .unwrap();

        assert!(script_context.contains(&context_key));
        assert_eq!(script_context.residents_len(&context_key), 1);
        let resident = script_context.residents(&context_key).next().unwrap();
        assert_eq!(resident.0, context_key);
        assert!(script_context.get_context(&context_key).is_some());

        // insert another into the same context
        assert!(
            script_context
                .insert_resident(context_key2.clone())
                .unwrap()
        );

        assert!(script_context.contains(&context_key2));
        let mut residents = script_context.residents(&context_key2).collect::<Vec<_>>();
        residents.sort_by_key(|r| r.0.entity());
        assert_eq!(residents[0].0, context_key2);
        assert_eq!(residents[1].0, context_key);
        assert_eq!(residents.len(), 2);
        assert_eq!(script_context.residents_len(&context_key2), 2);
    }
}
