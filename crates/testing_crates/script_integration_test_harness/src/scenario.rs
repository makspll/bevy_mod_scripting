use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    time::Instant,
};

use ::{
    bevy_app::{App, Plugin},
    bevy_asset::{AssetEvent, Handle, LoadState},
    bevy_ecs::{entity::Entity, system::Command, system::IntoSystem, world::World},
};
use anyhow::{Context, Error, anyhow};
use bevy_asset::{AssetServer, Assets};
use bevy_ecs::message::{Message, MessageCursor, Messages};
use bevy_log::info;
use bevy_mod_scripting_asset::{Language, LanguageExtensions, ScriptAsset};
use bevy_mod_scripting_bindings::ScriptValue;
use bevy_mod_scripting_core::{
    ConfigureScriptPlugin, IntoScriptPluginParams, callback_labels,
    commands::{AttachScript, DetachScript},
    event::{
        CallbackLabel, IntoCallbackLabel, OnScriptLoaded, OnScriptReloaded, OnScriptUnloaded,
        Recipients, ScriptCallbackMessage, ScriptCallbackResponseMessage, ScriptLifecycleMessage,
    },
    handler::event_handler,
    pipeline::{ActiveMachines, ScriptLoadingPipeline},
    script::{self, ContextPolicy, ScriptComponent, ScriptContexts},
};
use bevy_mod_scripting_display::DisplayProxy;
use bevy_mod_scripting_script::ScriptAttachment;
use bevy_mod_scripting_test_scenario_syntax::*;
use test_utils::test_data::setup_integration_test;

use crate::install_test_plugin;

const TIMEOUT_SECONDS: u64 = 10;

pub struct Scenario {
    pub steps: Vec<ScenarioStepSerialized>,
    pub context: ScenarioContext,
}

callback_labels!(
    OnTest => "on_test",
    OnTestPostUpdate => "on_test_post_update",
    OnTestLast => "on_test_last",
    CallbackA => "callback_a",
    CallbackB => "callback_b",
    CallbackC => "callback_c",
);

impl Scenario {
    /// Parses a scenario from a file.
    pub fn from_scenario_file(
        this_script_path: &Path,
        scenario_path: &Path,
    ) -> Result<Self, Error> {
        let content = std::fs::read_to_string(scenario_path).with_context(|| {
            format!("Failed to read scenario file: {}", scenario_path.display())
        })?;
        let lines = content
            .lines()
            .map(|line| line.trim())
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>();

        let steps = lines
            .into_iter()
            .map(|line| {
                ScenarioStepSerialized::from_flat_string(line)
                    .with_context(|| format!("Failed to parse scenario step: {line}"))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(Self {
            steps,
            context: ScenarioContext::new(this_script_path.to_path_buf()),
        })
    }

    pub fn scenario_error(
        watcher: &InterestingEventWatcher,
        steps: &[ScenarioStepSerialized],
        error_step: (usize, Error),
    ) -> Error {
        let msg = steps
            .iter()
            .enumerate()
            .map(|(i, step)| {
                let step = format!("#{i}: {}", step.to_flat_string().unwrap_or_default());
                // print events, in blue
                let event_colour_start = "\x1b[34m";
                let event_colour_end = "\x1b[0m";
                let step_events = watcher
                    .events
                    .iter()
                    .filter(|(_, step_no)| *step_no == i)
                    .flat_map(|(event, _)| event.lines())
                    .map(|line| format!("\n\t{event_colour_start}{line}{event_colour_end}"))
                    .collect::<Vec<_>>()
                    .join("");

                if i == error_step.0 {
                    let anyhow_error_pretty = format!("{:?}", error_step.1);
                    let tabulated = anyhow_error_pretty
                        .lines()
                        .map(|line| format!("\t{line}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let colour_start = "\x1b[31m";
                    let colour_end = "\x1b[0m";

                    format!("{colour_start}{step}\n{tabulated}{colour_end}{step_events}")
                } else {
                    format!("{step}{step_events}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n");

        anyhow::anyhow!(
            "Error in scenario:\n{}\n\nWith steps:\n{}",
            error_step.1,
            msg
        )
    }

    pub fn execute(mut self, mut app: App) -> Result<(), Error> {
        let original_steps = self.steps.clone();
        for (i, step) in self.steps.iter().enumerate() {
            info!(
                "Executing step #{i}: {}",
                step.to_flat_string().unwrap_or_default()
            );
            self.context.current_step_no = i;
            let parsed_step = self.parse_and_resolve(step.clone())?;
            if let Err(err) = parsed_step.execute(&mut self.context, &mut app) {
                let error =
                    Scenario::scenario_error(&self.context.event_log, &original_steps, (i, err));
                return Err(error);
            }
        }
        Ok(())
    }

    pub fn resolve_attachment(
        &self,
        attachment: ScenarioAttachment,
    ) -> Result<ScriptAttachment, Error> {
        match attachment {
            ScenarioAttachment::EntityScript { entity, script } => {
                let entity = self.context.get_entity(&entity)?;
                let script = self.context.get_script_handle(&script)?;
                Ok(ScriptAttachment::EntityScript(entity, script))
            }
            ScenarioAttachment::StaticScript { script } => {
                let script = self.context.get_script_handle(&script)?;
                Ok(ScriptAttachment::StaticScript(script))
            }
        }
    }

    pub fn resolve_recipients(&self, recipients: ScenarioRecipients) -> Result<Recipients, Error> {
        Ok(match recipients {
            ScenarioRecipients::AllScripts => Recipients::AllScripts,
            ScenarioRecipients::AllContexts => Recipients::AllContexts,
            ScenarioRecipients::EntityScript { entity, script } => Recipients::ScriptEntity(
                self.context.get_script_handle(&script)?,
                self.context.get_entity(&entity)?,
            ),
            ScenarioRecipients::StaticScript { script } => {
                Recipients::StaticScript(self.context.get_script_handle(&script)?)
            }
        })
    }

    pub fn resolve_label(label: ScenarioLabel) -> CallbackLabel {
        match label {
            ScenarioLabel::OnTest => OnTest.into(),
            ScenarioLabel::OnTestPostUpdate => OnTestPostUpdate.into(),
            ScenarioLabel::OnTestLast => OnTestLast.into(),
            ScenarioLabel::CallbackA => CallbackA.into(),
            ScenarioLabel::CallbackB => CallbackB.into(),
            ScenarioLabel::CallbackC => CallbackC.into(),
            ScenarioLabel::OnScriptLoaded => OnScriptLoaded.into(),
            ScenarioLabel::OnScriptUnloaded => OnScriptUnloaded.into(),
            ScenarioLabel::OnScriptReloaded => OnScriptReloaded.into(),
        }
    }

    pub fn resolve_context_policy(context_policy: Option<ContextMode>) -> ContextPolicy {
        match context_policy {
            Some(ContextMode::Global) => ContextPolicy::shared(),
            Some(ContextMode::PerEntity) => ContextPolicy::per_entity(),
            Some(ContextMode::PerEntityPerScript) => ContextPolicy::per_entity_and_script(),
            None => ContextPolicy::default(),
        }
    }

    pub fn parse_and_resolve(&self, step: ScenarioStepSerialized) -> Result<ScenarioStep, Error> {
        Ok(match step {
            ScenarioStepSerialized::AssertContextState { attachment, state } => {
                ScenarioStep::AssertContextState {
                    attachment: self.resolve_attachment(attachment)?,
                    state,
                }
            }
            ScenarioStepSerialized::SetTickBudget { tick_budget } => {
                ScenarioStep::SetTickBudget { tick_budget }
            }
            ScenarioStepSerialized::FinalizeApp => ScenarioStep::FinalizeApp,
            ScenarioStepSerialized::AssertContextResidents {
                script,
                residents_num,
            } => ScenarioStep::AssertContextResidents {
                script: self.resolve_attachment(script)?,
                residents_num,
            },
            ScenarioStepSerialized::AttachStaticScript { script } => {
                ScenarioStep::AttachStaticScript {
                    script: self.context.get_script_handle(&script)?,
                }
            }
            ScenarioStepSerialized::DetachStaticScript { script } => {
                ScenarioStep::DetachStaticScript {
                    script: self.context.get_script_handle(&script)?,
                }
            }
            ScenarioStepSerialized::SetCurrentLanguage { language } => {
                ScenarioStep::SetCurrentLanguage {
                    language: Self::parse_language(language),
                }
            }
            ScenarioStepSerialized::InstallPlugin {
                context_policy,
                emit_responses,
                tick_budget,
            } => ScenarioStep::InstallPlugin {
                context_policy: Self::resolve_context_policy(context_policy),
                emit_responses: emit_responses.unwrap_or(false),
                tick_budget,
            },
            ScenarioStepSerialized::DropScriptAsset { script } => ScenarioStep::DropScriptAsset {
                script: self.context.get_script_handle(&script)?,
            },
            ScenarioStepSerialized::RunUpdateOnce => ScenarioStep::RunUpdateOnce,
            ScenarioStepSerialized::EmitScriptCallbackEvent {
                label,
                recipients,
                language,
                emit_response,
                string_value,
            } => {
                let label = Self::resolve_label(label.clone());
                let recipients = self.resolve_recipients(recipients.clone())?;
                let language = language.map(Self::parse_language);
                let payload = string_value
                    .map(|s| vec![ScriptValue::String(s.into())])
                    .unwrap_or(vec![]);
                let mut event = ScriptCallbackMessage::new(label, payload, recipients, language);
                if emit_response {
                    event = event.with_response();
                }
                ScenarioStep::EmitScriptCallbackEvent { event }
            }
            ScenarioStepSerialized::AssertCallbackSuccess {
                label,
                attachment,
                expect_string_value,
                language,
            } => ScenarioStep::AssertCallbackSuccess {
                label: Self::resolve_label(label.clone()),
                script: self.resolve_attachment(attachment)?,
                expect_string_value,
                language: language.map(Self::parse_language),
            },
            ScenarioStepSerialized::SetupHandler { schedule, label } => {
                ScenarioStep::SetupHandler {
                    schedule,
                    label: Self::resolve_label(label),
                }
            }
            ScenarioStepSerialized::LoadScriptAs { path, as_name } => ScenarioStep::LoadScriptAs {
                path,
                as_name: as_name.to_string(),
            },
            ScenarioStepSerialized::WaitForScriptAssetLoaded { name } => {
                ScenarioStep::WaitForScriptAssetLoaded {
                    script: self.context.get_script_handle(&name)?,
                }
            }
            ScenarioStepSerialized::SpawnEntityWithScript { name, script } => {
                ScenarioStep::SpawnEntityWithScript {
                    script: self.context.get_script_handle(&script)?,
                    entity: name,
                }
            }
            ScenarioStepSerialized::SpawnEntity { name } => {
                ScenarioStep::SpawnEntity { entity: name }
            }
            ScenarioStepSerialized::AddScriptToEntity { name, script } => {
                ScenarioStep::AddScriptToEntity {
                    script: self.context.get_script_handle(&script)?,
                    name: self.context.get_entity(&name)?,
                }
            }
            ScenarioStepSerialized::RemoveScriptFromEntity { name, script } => {
                ScenarioStep::RemoveScriptFromEntity {
                    script: self.context.get_script_handle(&script)?,
                    name: self.context.get_entity(&name)?,
                }
            }
            ScenarioStepSerialized::ReloadScriptFrom { script, path } => {
                ScenarioStep::ReloadScriptFrom {
                    script: self.context.get_script_handle(&script)?,
                    path,
                }
            }
            ScenarioStepSerialized::AssertNoCallbackResponsesEmitted => {
                ScenarioStep::AssertNoCallbackResponsesEmitted
            }
            ScenarioStepSerialized::DespawnEntity { entity } => ScenarioStep::DespawnEntity {
                entity: self.context.get_entity(&entity)?,
            },
            ScenarioStepSerialized::Comment { comment } => ScenarioStep::Comment { comment },
        })
    }

    pub fn parse_language(language: ScenarioLanguage) -> Language {
        match language {
            ScenarioLanguage::Lua => Language::Lua,
            ScenarioLanguage::Rune => Language::Rune,
            ScenarioLanguage::ThisScriptLanguage => Language::External {
                name: SCENARIO_SELF_LANGUAGE_NAME.into(),
                one_indexed: false,
            },
        }
    }

    pub fn add_handler<T: IntoCallbackLabel + 'static, P: IntoScriptPluginParams>(
        schedule: ScenarioSchedule,
        app: &mut App,
    ) {
        let system = IntoSystem::into_system(event_handler::<T, P>)
            .with_name(T::into_callback_label().to_string());
        app.add_systems(schedule, system);
    }
}

/// What the steps do with the plugin of the current script language, see [`ScenarioContext::plugin`]
trait ScenarioPlugin {
    fn install(
        &self,
        app: &mut App,
        context_policy: ContextPolicy,
        emit_responses: bool,
        tick_budget: Option<usize>,
    );
    fn setup_handler(
        &self,
        app: &mut App,
        schedule: ScenarioSchedule,
        label: &CallbackLabel,
    ) -> Result<(), Error>;
    fn attach(&self, world: &mut World, attachment: ScriptAttachment);
    fn detach(&self, world: &mut World, attachment: ScriptAttachment);
    fn residents(&self, world: &World, attachment: &ScriptAttachment) -> usize;
    fn context_state(
        &self,
        world: &World,
        attachment: &ScriptAttachment,
    ) -> Option<ScenarioContextState>;
    fn set_tick_budget(&self, world: &mut World, tick_budget: Option<usize>);
}

/// Holds the function making the test version of the plugin
struct TestPlugin<P>(fn() -> P);

impl<P> ScenarioPlugin for TestPlugin<P>
where
    P: IntoScriptPluginParams + ConfigureScriptPlugin<P = P> + Plugin,
{
    fn install(
        &self,
        app: &mut App,
        context_policy: ContextPolicy,
        emit_responses: bool,
        tick_budget: Option<usize>,
    ) {
        let mut pipeline = ScriptLoadingPipeline::default();
        if let Some(budget) = tick_budget {
            pipeline.tick_budget = Some(budget);
        }
        app.add_plugins(
            (self.0)()
                .set_context_policy(context_policy)
                .set_pipeline_settings(pipeline)
                .emit_core_callback_responses(emit_responses),
        );
    }

    fn setup_handler(
        &self,
        app: &mut App,
        schedule: ScenarioSchedule,
        label: &CallbackLabel,
    ) -> Result<(), Error> {
        match label.to_string().as_str() {
            "on_test" => Scenario::add_handler::<OnTest, P>(schedule, app),
            "on_test_post_update" => Scenario::add_handler::<OnTestPostUpdate, P>(schedule, app),
            "on_test_last" => Scenario::add_handler::<OnTestLast, P>(schedule, app),
            "callback_a" => Scenario::add_handler::<CallbackA, P>(schedule, app),
            "callback_b" => Scenario::add_handler::<CallbackB, P>(schedule, app),
            "callback_c" => Scenario::add_handler::<CallbackC, P>(schedule, app),
            _ => {
                return Err(anyhow!(
                    "callback label: {label} is not allowed, you can only use one of a set of labels",
                ));
            }
        }
        Ok(())
    }

    fn attach(&self, world: &mut World, attachment: ScriptAttachment) {
        AttachScript::<P>::new(attachment).apply(world);
    }

    fn detach(&self, world: &mut World, attachment: ScriptAttachment) {
        DetachScript::<P>::new(attachment).apply(world);
    }

    fn residents(&self, world: &World, attachment: &ScriptAttachment) -> usize {
        world
            .resource::<ScriptContexts<P>>()
            .read()
            .residents_len(attachment)
    }

    fn context_state(
        &self,
        world: &World,
        attachment: &ScriptAttachment,
    ) -> Option<ScenarioContextState> {
        let context = world
            .resource::<ScriptContexts<P>>()
            .read()
            .get_context(attachment)?;
        Some(match context {
            script::Context::LoadedAndActive(_) => ScenarioContextState::LoadedAndActive,
            script::Context::Loading => ScenarioContextState::Loading,
            script::Context::LoadFailed => ScenarioContextState::LoadFailed,
            script::Context::Unloading(_) => ScenarioContextState::Unloading,
            script::Context::Reloading(_) => ScenarioContextState::Reloading,
        })
    }

    fn set_tick_budget(&self, world: &mut World, tick_budget: Option<usize>) {
        world.resource_mut::<ActiveMachines<P>>().budget = tick_budget;
    }
}

/// Serves as a chalkboard for the test scenario to write to and read from.
#[derive(Debug, Clone)]
pub struct ScenarioContext {
    pub script_handles: HashMap<String, Handle<ScriptAsset>>,
    pub entities: HashMap<String, Entity>,
    pub scenario_time_started: Instant,
    pub this_script_asset_relative_path: PathBuf,
    pub event_log: InterestingEventWatcher,
    pub current_step_no: usize,
    pub current_script_language: Option<Language>,
    pub initialized_app: bool,
}

#[derive(Debug, Clone, Default)]
pub struct InterestingEventWatcher {
    pub events: Vec<(String, usize)>,
    pub asset_event_cursor: MessageCursor<AssetEvent<ScriptAsset>>,
    pub script_lifecycle_events_cursor: MessageCursor<ScriptLifecycleMessage>,
    pub script_response_cursor: MessageCursor<ScriptCallbackResponseMessage>,
    pub script_responses_queue: VecDeque<ScriptCallbackResponseMessage>,
}

impl InterestingEventWatcher {
    pub fn log_events(&mut self, step_no: usize, world: &World) {
        let asset_events = world.resource::<Messages<AssetEvent<ScriptAsset>>>();
        let script_lifecycle_events = world.resource::<Messages<ScriptLifecycleMessage>>();
        let script_responses = world.resource::<Messages<ScriptCallbackResponseMessage>>();
        let mut tracked_with_id = Vec::default();
        for (event, id) in self.asset_event_cursor.read_with_id(asset_events) {
            tracked_with_id.push((id.id, format!("AssetEvent : {event:?}")));
        }
        for (event, id) in self
            .script_lifecycle_events_cursor
            .read_with_id(script_lifecycle_events)
        {
            tracked_with_id.push((id.id, format!("ScriptLifecycleMessage: {event:?}")));
        }
        let mut script_responses_by_id = Vec::default();
        for (event, id) in self.script_response_cursor.read_with_id(script_responses) {
            script_responses_by_id.push((id.id, event.clone()));
            tracked_with_id.push((id.id, format!("ScriptResponse: {event:?}")));
        }

        script_responses_by_id.sort_by_key(|(id, _)| *id);
        tracked_with_id.sort_by_key(|(id, _)| *id);
        for (_, event) in tracked_with_id {
            self.events.push((event, step_no));
        }
        for event in script_responses_by_id {
            self.script_responses_queue.push_back(event.1);
        }
    }
}

impl ScenarioContext {
    pub fn new(script_asset_path: PathBuf) -> Self {
        Self {
            scenario_time_started: Instant::now(),
            script_handles: HashMap::new(),
            this_script_asset_relative_path: script_asset_path,
            entities: HashMap::new(),
            event_log: InterestingEventWatcher::default(),
            current_step_no: 0,
            current_script_language: None,
            initialized_app: false,
        }
    }

    /// Returns a path relative to the parent of the current script in the "assets" frame of reference.
    pub fn scenario_path(&self, path: &PathBuf) -> PathBuf {
        self.this_script_asset_relative_path
            .parent()
            .unwrap_or(&PathBuf::new())
            .join(path)
    }

    /// Returns the absolute path to the assets directory
    pub fn assets_path(&self) -> PathBuf {
        PathBuf::from(std::env::var("BEVY_ASSET_ROOT").ok().unwrap()).join("assets")
    }

    /// Resolves an assset relative scenario path to an absolute path using the assets manifest path.
    pub fn absolute_scenario_path(&self, path: &PathBuf) -> PathBuf {
        self.assets_path().join(self.scenario_path(path))
    }

    /// The plugin of the language selected with the `SetCurrentLanguage` step
    fn plugin(&self) -> Result<Box<dyn ScenarioPlugin>, Error> {
        match &self.current_script_language {
            #[cfg(feature = "lua")]
            Some(Language::Lua) => Ok(Box::new(TestPlugin(crate::make_test_lua_plugin))),
            #[cfg(feature = "rune")]
            Some(Language::Rune) => Ok(Box::new(TestPlugin(crate::make_test_rune_plugin))),
            language => Err(anyhow!(
                "Unsupported script language: {language:?}. Did you miss a `SetCurrentLanguage` step?"
            )),
        }
    }

    pub fn get_script_handle(&self, name: &str) -> Result<Handle<ScriptAsset>, Error> {
        self
            .script_handles
            .get(name)
            .cloned()
            .ok_or_else(|| anyhow!("Script with name '{name}' not found in context. Did you miss a `LoadScriptAs` step?"))
    }

    pub fn get_entity(&self, name: &str) -> Result<Entity, Error> {
        self
            .entities
            .get(name)
            .cloned()
            .ok_or_else(|| anyhow!("Entity with name '{name}' not found in context. Did you miss a `SpawnEntityWithScript` step?"))
    }
}

#[derive(Debug)]
pub enum ScenarioStep {
    /// A comment in the scenario, ignored during execution.
    Comment {
        comment: String,
    },
    /// Installs the scripting plugin with the given context policy and whether to emit responses.
    InstallPlugin {
        context_policy: ContextPolicy,
        emit_responses: bool,
        tick_budget: Option<usize>,
    },
    /// Finalizes the app, cleaning up resources and preparing for the next steps.
    FinalizeApp,
    SetCurrentLanguage {
        language: Language,
    },

    /// Sets up a handler for the given schedule and label.
    /// You can onle use one of the following callbacks:
    /// - `on_test`
    /// - `on_test_post_update`
    /// - `on_test_last`
    /// - `callback_a`
    /// - `callback_b`
    /// - `callback_c`
    ///
    /// and main bevy schedule labels.
    SetupHandler {
        schedule: ScenarioSchedule,
        label: CallbackLabel,
    },
    /// Loads a script from the given path and assigns it a name,
    /// this handle can be used later when loaded.
    LoadScriptAs {
        path: PathBuf,
        as_name: String,
    },
    /// Waits until the script with the given name is loaded.
    WaitForScriptAssetLoaded {
        script: Handle<ScriptAsset>,
    },
    /// Spawns an entity with no components
    SpawnEntity {
        entity: String,
    },
    /// Spawns an entity with the given name and attaches the given script to it.
    SpawnEntityWithScript {
        script: Handle<ScriptAsset>,
        entity: String,
    },
    AttachStaticScript {
        script: Handle<ScriptAsset>,
    },
    DetachStaticScript {
        script: Handle<ScriptAsset>,
    },
    /// Drops the named script asset from the scenario context.
    DropScriptAsset {
        script: Handle<ScriptAsset>,
    },

    /// Emits a ScriptCallbackMessage
    EmitScriptCallbackEvent {
        event: ScriptCallbackMessage,
    },

    /// Run the app update loop once
    RunUpdateOnce,

    /// Asserts that a callback response was triggered for the given label and from the given recipient
    AssertCallbackSuccess {
        label: CallbackLabel,
        script: ScriptAttachment,
        expect_string_value: Option<String>,
        language: Option<Language>,
    },

    /// Asserts that no more callback events are left to process.
    AssertNoCallbackResponsesEmitted,

    /// Reloads script with the given name from the specified path.
    ReloadScriptFrom {
        script: Handle<ScriptAsset>,
        path: PathBuf,
    },
    /// Asserts that a context for the given attachment does not exist
    AssertContextResidents {
        script: ScriptAttachment,
        residents_num: usize,
    },

    /// Despawns the entity with the given name.
    DespawnEntity {
        entity: Entity,
    },
    /// Asserts that the context corresponding to this attachment is in the given state
    AssertContextState {
        attachment: ScriptAttachment,
        state: ScenarioContextState,
    },
    SetTickBudget {
        tick_budget: Option<usize>,
    },
    AddScriptToEntity {
        script: Handle<ScriptAsset>,
        name: Entity,
    },
    RemoveScriptFromEntity {
        script: Handle<ScriptAsset>,
        name: Entity,
    },
}

/// Execution
impl ScenarioStep {
    pub fn run_update_catching_error_events(
        context: &mut ScenarioContext,
        app: &mut App,
    ) -> Result<(), Error> {
        bevy_log::info!("Executing all schedules");
        app.update();

        // add watched events
        let world = app.world_mut();
        context.event_log.log_events(context.current_step_no, world);
        if context.scenario_time_started.elapsed().as_secs() > TIMEOUT_SECONDS {
            return Err(anyhow!(
                "Test scenario timed out after {TIMEOUT_SECONDS} seconds",
            ));
        }
        Ok(())
    }

    /// Will execute the app update loop until an event of type `T` is received or we timeout.
    pub fn execute_until_event<
        T: Message + Clone,
        E,
        F: Fn(&T) -> bool,
        G: Fn(&World) -> Option<E>,
    >(
        context: &mut ScenarioContext,
        app: &mut App,
        filter: F,
        early_exit: G,
    ) -> Result<Result<Vec<T>, E>, Error> {
        let mut event_cursor = MessageCursor::<T>::default();
        loop {
            {
                let world = app.world_mut();
                let events = world.resource::<Messages<T>>();

                let events = event_cursor
                    .read(events)
                    .filter(|&e| filter(e))
                    .cloned()
                    .collect::<Vec<_>>();
                if !events.is_empty() {
                    return Ok(Ok(events));
                }
                if let Some(e) = early_exit(world) {
                    return Ok(Err(e));
                }
            }
            Self::run_update_catching_error_events(context, app)
                .with_context(|| format!("timed out waiting for event {}", stringify!(T)))?;
        }
    }

    pub fn execute(self, context: &mut ScenarioContext, app: &mut App) -> Result<(), Error> {
        match self {
            ScenarioStep::SetCurrentLanguage { language } => {
                let language = if matches!(&language, Language::External { name, .. } if name == SCENARIO_SELF_LANGUAGE_NAME)
                {
                    // main script language can be gotten from the "this_script_asset_relative_path"
                    let extension = context
                        .this_script_asset_relative_path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .unwrap_or_default();
                    let extensions = LanguageExtensions::default();
                    match extensions.get(extension) {
                        Some(language) => language.clone(),
                        None => {
                            return Err(anyhow!(
                                "Unknown script language for extension: {extension}",
                            ));
                        }
                    }
                } else {
                    language
                };

                context.current_script_language = Some(language);
                info!(
                    "Set current script language to: {:?}",
                    context.current_script_language
                );
            }
            ScenarioStep::FinalizeApp => {
                app.finish();
                app.cleanup();
                info!("App finalized and cleaned up");
            }
            ScenarioStep::InstallPlugin {
                context_policy,
                emit_responses,
                tick_budget,
            } => {
                if !context.initialized_app {
                    *app = setup_integration_test(|_, _| {});
                    install_test_plugin(app, true);
                    context.initialized_app = true;
                }
                context
                    .plugin()?
                    .install(app, context_policy, emit_responses, tick_budget);
            }
            ScenarioStep::LoadScriptAs { path, as_name } => {
                let path = if path.ends_with(SCENARIO_SELF_SCRIPT_NAME) {
                    context
                        .this_script_asset_relative_path
                        .file_name()
                        .unwrap_or_default()
                        .into()
                } else {
                    path.clone()
                };
                let asset_server = app.world_mut().resource::<AssetServer>();
                let script_handle = asset_server.load(context.scenario_path(&path));
                context
                    .script_handles
                    .insert(as_name.to_string(), script_handle);

                info!(
                    "Script '{as_name}' marked for loading from path '{}'",
                    path.display()
                );
            }
            ScenarioStep::WaitForScriptAssetLoaded { script } => {
                let res = Self::execute_until_event::<AssetEvent<ScriptAsset>, _, _, _>(
                    context,
                    app,
                    |e| e.is_added(script.id()),
                    |w| {
                        let server = w.resource::<AssetServer>();
                        if let LoadState::Failed(r) = server.load_state(script.id()) {
                            Some(r)
                        } else {
                            None
                        }
                    },
                )?;

                if let Err(e) = res {
                    return Err(anyhow!("Failed to load script: {e}"));
                }

                info!("Script '{}' loaded successfully", script.display());
            }
            ScenarioStep::SetupHandler { schedule, label } => {
                context.plugin()?.setup_handler(app, schedule, &label)?;
            }
            ScenarioStep::SpawnEntityWithScript {
                entity: name,
                script,
            } => {
                let entity = app
                    .world_mut()
                    .spawn(ScriptComponent::new([script.clone()]))
                    .id();

                context.entities.insert(name.to_string(), entity);
                info!(
                    "Spawned entity '{entity}' with script '{}'",
                    script.display()
                );
            }
            ScenarioStep::SpawnEntity { entity: name } => {
                let entity = app.world_mut().spawn_empty().id();
                context.entities.insert(name.to_string(), entity);
                info!("Spawned empty entity '{entity}'");
            }

            ScenarioStep::EmitScriptCallbackEvent { event } => {
                app.world_mut().write_message(event.clone());
            }
            ScenarioStep::AssertCallbackSuccess {
                label,
                script,
                expect_string_value,
                language,
            } => {
                let next_event = context.event_log.script_responses_queue.pop_front();

                if let Some(event) = next_event {
                    let language_correct = language.is_none_or(|l| l == event.language);
                    if event.label != label || event.context_key != script || !language_correct {
                        return Err(anyhow!(
                            "Callback '{label}' for attachment: '{script}' was not the next event, found: {event:?}. Order of events was incorrect."
                        ));
                    }

                    match &event.response {
                        Ok(val) => {
                            info!(
                                "Callback '{label}' for attachment: '{script}' succeeded, with value: {val:?}"
                            );

                            if let Some(expected_string) = expect_string_value.as_ref()
                                && !matches!(val, ScriptValue::String(s) if s.as_ref() == expected_string.as_str())
                            {
                                return Err(anyhow!(
                                    "Callback '{label}' for attachment: '{script}' expected: {expected_string}, but got: {val:#?}",
                                ));
                            }
                        }
                        Err(e) => {
                            return Err(anyhow!(
                                "Callback '{label}' for attachment: '{script}' failed with error: {e:#?}",
                            ));
                        }
                    }
                } else {
                    return Err(anyhow!(
                        "No callback response event found for label: {label} and attachment: {script}"
                    ));
                }
            }
            ScenarioStep::RunUpdateOnce => {
                Self::run_update_catching_error_events(context, app)?;
            }
            ScenarioStep::DropScriptAsset { script } => {
                // later steps still refer to the script, and Bevy has no weak handles: this one has the same id, but
                // comes from another collection, so it doesn't keep the asset alive
                let unrelated = Assets::<ScriptAsset>::default();
                let weak = std::iter::repeat_with(|| unrelated.reserve_handle())
                    .take(1024)
                    .find(|handle| handle == &script)
                    .ok_or_else(|| anyhow!("Can't drop script asset with id '{}'", script.id()))?;
                for (name, handle) in &mut context.script_handles {
                    if handle == &script {
                        *handle = weak.clone();
                        info!("Dropped script asset '{name}' from context");
                    }
                }
            }
            ScenarioStep::ReloadScriptFrom { script, path } => {
                let mut assets = app.world_mut().resource_mut::<Assets<ScriptAsset>>();

                let absolute_path = context.absolute_scenario_path(&path);

                if let Some(mut existing) = assets.get_mut(&script) {
                    let content = std::fs::read_to_string(&absolute_path).with_context(|| {
                        format!("Failed to read script file: {}", absolute_path.display())
                    })?;
                    let boxed_byte_arr = content.into_bytes().into_boxed_slice();
                    *existing = ScriptAsset {
                        content: boxed_byte_arr,
                        language: existing.language.clone(),
                    };
                } else {
                    return Err(anyhow!(
                        "Script asset with id '{}' not found in context. Tried reloading from path: {}",
                        script.id(),
                        path.display()
                    ));
                }
            }
            ScenarioStep::AssertNoCallbackResponsesEmitted => {
                let next_event = context.event_log.script_responses_queue.pop_front();
                if next_event.is_some() {
                    return Err(anyhow!(
                        "Expected no callback responses to be emitted, but found: {next_event:?}"
                    ));
                } else {
                    info!("No callback responses emitted as expected");
                }
            }
            ScenarioStep::DespawnEntity { entity } => {
                let success = app.world_mut().despawn(entity);
                if !success {
                    return Err(anyhow!(
                        "Failed to despawn entity with name '{entity}'. It may not exist.",
                    ));
                } else {
                    info!("Despawning entity with name '{entity}'",);
                }
            }
            ScenarioStep::AttachStaticScript { script } => {
                let attachment = ScriptAttachment::StaticScript(script.clone());
                context.plugin()?.attach(app.world_mut(), attachment);
                info!("Attached static script with handle: {}", script.id());
            }
            ScenarioStep::DetachStaticScript { script } => {
                let attachment = ScriptAttachment::StaticScript(script.clone());
                context.plugin()?.detach(app.world_mut(), attachment);
                info!("Detached static script with handle: {}", script.id());
            }
            ScenarioStep::AssertContextResidents {
                script,
                residents_num,
            } => {
                let residents = context.plugin()?.residents(app.world(), &script);
                if residents != residents_num {
                    return Err(anyhow!(
                        "Expected {residents_num} residents for script attachment: {script}, but found {residents}",
                    ));
                } else {
                    info!("Script attachment: {script} has {residents} residents as expected",);
                }
            }
            ScenarioStep::Comment { comment } => {
                // Comments are ignored, do nothing, log it though for debugging
                info!("Comment: {comment}");
            }
            ScenarioStep::AssertContextState {
                attachment: script,
                state,
            } => {
                let got_state = context.plugin()?.context_state(app.world(), &script);
                if got_state != Some(state.clone()) {
                    return Err(anyhow!(
                        "Expected {state:?} state for script attachment: {script}, but found {got_state:?}",
                    ));
                } else {
                    info!("Script attachment: {script} context has state {state:?} as expected",);
                }
            }
            ScenarioStep::SetTickBudget { tick_budget } => {
                context
                    .plugin()?
                    .set_tick_budget(app.world_mut(), tick_budget);
            }
            ScenarioStep::AddScriptToEntity { script, name } => {
                let world = app.world_mut();
                world
                    .entity_mut(name)
                    .entry::<ScriptComponent>()
                    .and_modify(|mut c| c.0.push(script.clone()))
                    .or_insert_with(|| ScriptComponent(vec![script]));
            }
            ScenarioStep::RemoveScriptFromEntity { script, name } => {
                let world = app.world_mut();
                let mut entity = world.entity_mut(name);
                let mut component = match entity.get_mut::<ScriptComponent>() {
                    Some(component) => component,
                    None => {
                        return Err(anyhow!(
                            "Expected script {script:?} to exist on entity {name}"
                        ));
                    }
                };
                component.0.retain(|c| c != &script);
            }
        }
        Ok(())
    }
}
