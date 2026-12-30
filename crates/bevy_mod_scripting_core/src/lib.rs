//! Core functionality for the bevy_mod_scripting framework.
//!
//! Contains language agnostic systems and types for handling scripting in bevy.

use std::sync::Arc;

use crate::{
    callbacks::{ScriptCallbacks, ScriptCallbacksPlugin},
    config::{GetPluginThreadConfig, ScriptingPluginConfiguration},
    context::{ContextLoadFn, ContextReloadFn},
    error::ScriptError,
    event::ScriptErrorMessage,
    handler::{
        run_callback_on_recipients, run_queued_callbacks_system, script_error_logger,
        send_script_errors,
    },
    pipeline::ScriptLoadingPipeline,
    script::{ScriptComponentsChangeCache, script_component_changed_handler},
    script_system::{ScriptSystems, apply_script_system_changes},
};
use bevy_app::{App, First, Last, MainScheduleOrder, Plugin, PostUpdate, PreUpdate};
use bevy_asset::{AssetApp, Handle};
use bevy_ecs::schedule::IntoScheduleConfigs;
use bevy_ecs::{
    reflect::{AppTypeRegistry, ReflectComponent},
    resource::Resource,
    schedule::{ScheduleLabel, SystemSet},
};
use bevy_log::error;
use bevy_mod_scripting_asset::{Language, LanguageExtensions, ScriptAsset, ScriptAssetLoader};
use bevy_mod_scripting_display::DisplayProxy;

use bevy_mod_scripting_bindings::{
    AppReprRegistry, AppScheduleRegistry, AppScriptCallbackRunners, AppScriptFunctionRegistry,
    DynamicScriptComponentPlugin, MarkAsCore, ScriptObserverPlugin, ScriptSchema, ScriptValue,
};
use context::{Context, ContextInitializer, ContextPreHandlingInitializer};
use event::{ScriptCallbackMessage, ScriptCallbackResponseMessage};
use handler::HandlerFn;
use parking_lot::RwLock;
use runtime::{Runtime, RuntimeInitializer};
use script::{ContextPolicy, ScriptComponent, ScriptContexts};

pub mod callbacks;
pub mod commands;
pub mod config;
pub mod context;

pub mod error;
pub mod event;
pub mod handler;
pub mod pipeline;
pub mod runtime;
pub mod script;
pub mod script_system;
#[derive(SystemSet, Hash, Debug, Eq, PartialEq, Clone)]
/// Labels for various BMS systems
pub enum ScriptingSystemSet {
    /// Systems in [`PreUpdate`] dispatching pipeline events whenever handles are added or removed from [`ScriptComponent`]'s
    SyncScriptingComponents,

    /// Systems in [`Last`] running script callbacks which were queued but could not run as soon as the callback queueing them finished,
    /// see [`handler::run_queued_callbacks_system`]
    RunQueuedCallbacks,

    /// The system in [`FreezeScriptSchema`] freezing the [`ScriptSchema`]
    FreezeSchema,
}

/// The startup schedule freezing the [`ScriptSchema`]. Runs once, before every other startup schedule, including the
/// `OnEnter` of initial states, so all of them can use the schema.
///
/// Types and functions are normally registered while the app is built. Those which can't be, are registered before
/// [`ScriptingSystemSet::FreezeSchema`]:
///
/// ```
/// # use bevy_app::App;
/// # use bevy_ecs::prelude::*;
/// # use bevy_mod_scripting_core::{BMSScriptingInfrastructurePlugin, FreezeScriptSchema, ScriptingSystemSet};
/// fn register_functions(world: &mut World) { /* NamespaceBuilder::<MyType>::new(world).. */ }
///
/// # let mut app = App::new();
/// # app.add_plugins((bevy_asset::AssetPlugin::default(), BMSScriptingInfrastructurePlugin));
/// app.add_systems(
///     FreezeScriptSchema,
///     register_functions.before(ScriptingSystemSet::FreezeSchema),
/// );
/// ```
///
/// Whole schedules are ordered against it with [`MainScheduleOrder::insert_startup_before`] and
/// [`MainScheduleOrder::insert_startup_after`], once the scripting plugins are added.
#[derive(ScheduleLabel, Hash, Debug, Eq, PartialEq, Clone, Default)]
pub struct FreezeScriptSchema;

/// Types which act like scripting plugins, by selecting a context and runtime
/// Each individual combination of context and runtime has specific infrastructure built for it and does not interact with other scripting plugins
///
/// When implementing a new scripting plugin, also ensure the following implementations exist:
/// - [`Plugin`] for the plugin, both [`Plugin::build`] and [`Plugin::finish`] methods need to be dispatched to the underlying [`ScriptingPlugin`] struct
/// - [`AsMut<ScriptingPlugin<Self>>`] for the plugin struct
pub trait IntoScriptPluginParams: 'static + GetPluginThreadConfig<Self> {
    /// The language of the scripts
    const LANGUAGE: Language;
    /// The context type used for the scripts
    type C: Context;
    /// The runtime type used for the scripts
    type R: Runtime;

    /// Build the runtime
    fn build_runtime() -> Self::R;

    /// Returns the handler function for the plugin
    fn handler() -> HandlerFn<Self>;

    /// Returns the context loader function for the plugin
    fn context_loader() -> ContextLoadFn<Self>;

    /// Returns the context reloader function for the plugin
    fn context_reloader() -> ContextReloadFn<Self>;
}

/// Bevy plugin enabling scripting within the bevy mod scripting framework
pub struct ScriptingPlugin<P: IntoScriptPluginParams> {
    /// Functions configuring the runtime after it is created
    pub runtime_initializers: Vec<RuntimeInitializer<P>>,

    /// The strategy used to assign contexts to scripts
    pub context_policy: ContextPolicy,

    /// Declares the file extensions this plugin supports
    pub supported_extensions: Vec<&'static str>,

    /// initializers for the contexts, run when loading the script
    pub context_initializers: Vec<ContextInitializer<P>>,

    /// initializers for the contexts run every time before handling events
    pub context_pre_handling_initializers: Vec<ContextPreHandlingInitializer<P>>,

    /// Whether to emit responses from core script callbacks like `on_script_loaded` or `on_script_unloaded`.
    pub emit_responses: bool,

    /// The settings customising the processing (loading, unloading etc.) pipeline for this plugin
    pub processing_pipeline_plugin: ScriptLoadingPipeline<P>,
}

impl<P> std::fmt::Debug for ScriptingPlugin<P>
where
    P: IntoScriptPluginParams,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptingPlugin")
            .field("context_policy", &self.context_policy)
            .field("language", &P::LANGUAGE)
            .field("context_initializers", &self.context_initializers)
            .field(
                "context_pre_handling_initializers",
                &self.context_pre_handling_initializers,
            )
            .field("emit_responses", &self.emit_responses)
            .finish()
    }
}

impl<P: IntoScriptPluginParams> Default for ScriptingPlugin<P> {
    fn default() -> Self {
        Self {
            runtime_initializers: Default::default(),
            context_policy: ContextPolicy::default(),
            supported_extensions: Default::default(),
            context_initializers: Default::default(),
            context_pre_handling_initializers: Default::default(),
            emit_responses: false,
            processing_pipeline_plugin: Default::default(),
        }
    }
}

#[profiling::all_functions]
impl<P: IntoScriptPluginParams> Plugin for ScriptingPlugin<P> {
    fn build(&self, app: &mut App) {
        let runtime = P::build_runtime();
        for initializer in &self.runtime_initializers {
            if let Err(e) = initializer(&runtime) {
                error!("Error initializing runtime: {:?}. Continuing.", e);
            }
        }

        let config = ScriptingPluginConfiguration::<P> {
            pre_handling_callbacks: Vec::leak(self.context_pre_handling_initializers.clone()),
            context_initialization_callbacks: Vec::leak(self.context_initializers.clone()),
            emit_responses: self.emit_responses,
            runtime: Box::leak(Box::new(runtime)),
            language_extensions: Box::leak(Box::new(LanguageExtensions::new(
                self.supported_extensions
                    .iter()
                    .map(|&ext| (ext, P::LANGUAGE.clone())),
            ))),
        };

        P::set_world_local_config(app.world().id(), config);

        app.insert_resource(ScriptContexts::<P>::new(self.context_policy.clone()));
        register_callback_runner::<P>(app);
        app.init_resource::<ScriptComponentsChangeCache>();
        let all_extensions = app
            .world_mut()
            .get_resource_or_init::<AllLanguageExtensions>()
            .0
            .clone();
        app.register_asset_loader(ScriptAssetLoader::new(
            config.language_extensions,
            all_extensions,
        ));

        app.add_plugins((
            self.processing_pipeline_plugin.clone(),
            ScriptCallbacksPlugin::<P>::default(),
        ));

        register_types(app);
    }
}

/// The file extensions of every scripting plugin, shared by their [`ScriptAssetLoader`]s.
#[derive(Resource)]
struct AllLanguageExtensions(Arc<RwLock<LanguageExtensions>>);

impl Default for AllLanguageExtensions {
    fn default() -> Self {
        Self(Arc::new(RwLock::new(LanguageExtensions::new([]))))
    }
}

/// Lets language agnostic code run callbacks in this plugin's scripts, see [`AppScriptCallbackRunners`].
fn register_callback_runner<P: IntoScriptPluginParams>(app: &mut App) {
    let world = app.world_mut();
    let script_contexts = world.get_resource_or_init::<ScriptContexts<P>>().clone();
    let script_callbacks = world.get_resource_or_init::<ScriptCallbacks<P>>().clone();
    world
        .get_resource_or_init::<AppScriptCallbackRunners>()
        .register(
            P::LANGUAGE,
            Arc::new(move |world, recipients, label, args| {
                run_callback_on_recipients::<P>(
                    &script_contexts,
                    &script_callbacks,
                    world,
                    recipients,
                    label,
                    args,
                )
            }),
        );
}

impl<P: IntoScriptPluginParams> ScriptingPlugin<P> {
    /// Adds a context initializer to the plugin
    ///
    /// Initializers will be run every time a context is loaded or re-loaded and before any events are handled
    pub fn add_context_initializer(&mut self, initializer: ContextInitializer<P>) -> &mut Self {
        self.context_initializers.push(initializer);
        self
    }

    /// Adds a context pre-handling initializer to the plugin.
    ///
    /// Initializers will be run every time before handling events and after the context is loaded or re-loaded.
    pub fn add_context_pre_handling_initializer(
        &mut self,
        initializer: ContextPreHandlingInitializer<P>,
    ) -> &mut Self {
        self.context_pre_handling_initializers.push(initializer);
        self
    }

    /// Adds a runtime initializer to the plugin.
    ///
    /// Initializers will be run after the runtime is created, but before any contexts are loaded.
    pub fn add_runtime_initializer(&mut self, initializer: RuntimeInitializer<P>) -> &mut Self {
        self.runtime_initializers.push(initializer);
        self
    }

    /// Sets the script pipeline settings plugin
    pub fn set_pipeline_settings(&mut self, pipeline: ScriptLoadingPipeline<P>) -> &mut Self {
        self.processing_pipeline_plugin = pipeline;
        self
    }
}

/// Utility trait for configuring all scripting plugins.
pub trait ConfigureScriptPlugin {
    /// The type of the plugin to configure
    type P: IntoScriptPluginParams;

    /// Add a context initializer to the plugin
    fn add_context_initializer(self, initializer: ContextInitializer<Self::P>) -> Self;

    /// Add a context pre-handling initializer to the plugin
    fn add_context_pre_handling_initializer(
        self,
        initializer: ContextPreHandlingInitializer<Self::P>,
    ) -> Self;

    /// Add a runtime initializer to the plugin
    fn add_runtime_initializer(self, initializer: RuntimeInitializer<Self::P>) -> Self;

    /// Switch the context assigning strategy to the given policy.
    ///
    /// Some context policies might work in unexpected ways.
    /// For example, a single shared context might cause issues with scripts overriding each other's handlers.
    fn set_context_policy(self, context_policy: ContextPolicy) -> Self;

    /// Whether to emit responses from core script callbacks like `on_script_loaded` or `on_script_unloaded`.
    /// By default, this is `false` and responses are not emitted.
    ///
    /// You won't be able to react to these events until after contexts are fully loaded,
    /// but they might be useful for other purposes, such as debugging or logging.
    fn emit_core_callback_responses(self, emit_responses: bool) -> Self;

    /// Adds a supported file extension for the plugin's language.
    fn add_supported_extension(self, extension: &'static str) -> Self;

    /// removes a supported file extension for the plugin's language.
    fn remove_supported_extension(self, extension: &'static str) -> Self;

    /// Sets the script pipeline settings plugin
    fn set_pipeline_settings(self, pipeline: ScriptLoadingPipeline<Self::P>) -> Self;
}

impl<P: IntoScriptPluginParams + AsMut<ScriptingPlugin<P>>> ConfigureScriptPlugin for P {
    type P = P;

    fn add_context_initializer(mut self, initializer: ContextInitializer<Self::P>) -> Self {
        self.as_mut().add_context_initializer(initializer);
        self
    }

    fn add_context_pre_handling_initializer(
        mut self,
        initializer: ContextPreHandlingInitializer<Self::P>,
    ) -> Self {
        self.as_mut()
            .add_context_pre_handling_initializer(initializer);
        self
    }

    fn add_runtime_initializer(mut self, initializer: RuntimeInitializer<Self::P>) -> Self {
        self.as_mut().add_runtime_initializer(initializer);
        self
    }

    fn set_context_policy(mut self, policy: ContextPolicy) -> Self {
        self.as_mut().context_policy = policy;
        self
    }

    fn emit_core_callback_responses(mut self, emit_responses: bool) -> Self {
        self.as_mut().emit_responses = emit_responses;
        self
    }

    fn add_supported_extension(mut self, extension: &'static str) -> Self {
        self.as_mut().supported_extensions.push(extension);
        self
    }

    fn remove_supported_extension(mut self, extension: &'static str) -> Self {
        self.as_mut()
            .supported_extensions
            .retain(|&ext| ext != extension);
        self
    }

    fn set_pipeline_settings(mut self, pipeline: ScriptLoadingPipeline<P>) -> Self {
        self.as_mut().set_pipeline_settings(pipeline);
        self
    }
}

/// Ensures all types with `ReflectComponent` type data are pre-registered with component ID's
fn pre_register_components(app: &mut App) {
    let type_registry = app
        .world_mut()
        .get_resource_or_init::<AppTypeRegistry>()
        .clone();
    let type_registry = type_registry.read();

    let world = app.world_mut();
    for (_, data) in type_registry.iter_with_data::<ReflectComponent>() {
        data.register_component(world);
    }
}

/// A plugin defining shared settings between various scripting plugins
/// It is necessary to register this plugin for any of them to work
#[derive(Default)]
pub struct BMSScriptingInfrastructurePlugin;

impl Plugin for BMSScriptingInfrastructurePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<ScriptErrorMessage>()
            .add_message::<ScriptCallbackMessage>()
            .add_message::<ScriptCallbackResponseMessage>()
            .init_asset::<ScriptAsset>()
            .init_resource::<AppScriptFunctionRegistry>()
            .init_resource::<AppReprRegistry>()
            .init_resource::<AppScriptCallbackRunners>()
            .insert_resource(AppScheduleRegistry::new());

        app.register_type::<ScriptAsset>();
        app.register_type::<Handle<ScriptAsset>>();
        // lets scripts read script assets through their handles, i.e. `ScriptAsset.get_asset(handle)`
        app.register_asset_reflect::<ScriptAsset>();
        app.register_type_data::<Handle<ScriptAsset>, MarkAsCore>();

        app.add_systems(
            PreUpdate,
            script_component_changed_handler.in_set(ScriptingSystemSet::SyncScriptingComponents),
        );

        app.add_systems(
            Last,
            run_queued_callbacks_system.in_set(ScriptingSystemSet::RunQueuedCallbacks),
        );

        // changes to script systems in running schedules are applied in between schedules, twice so that
        // changes to `Last` itself are applied too
        app.init_resource::<ScriptSystems>()
            .add_systems(
                FreezeScriptSchema,
                freeze_script_schema.in_set(ScriptingSystemSet::FreezeSchema),
            )
            .add_systems(First, apply_script_system_changes)
            .add_systems(
                Last,
                apply_script_system_changes.after(ScriptingSystemSet::RunQueuedCallbacks),
            );

        // first, so that it's also before the `OnEnter` of initial states, which run before `PreStartup`
        app.world_mut()
            .get_resource_or_init::<MainScheduleOrder>()
            .startup_labels
            .insert(0, FreezeScriptSchema.intern());

        app.add_systems(PostUpdate, script_error_logger);

        // errors of script observer callbacks are reported like those of other callbacks
        app.world()
            .resource::<AppScriptCallbackRunners>()
            .set_error_sink(Arc::new(|world, attachment, context, error| {
                let mut error = ScriptError::from(error).with_context(context);
                if let Some(attachment) = attachment {
                    error = error.with_script(attachment.script().display());
                }
                send_script_errors(world, [&error]);
            }));

        DynamicScriptComponentPlugin.build(app);
        ScriptObserverPlugin.build(app);
    }

    fn finish(&self, app: &mut App) {
        // Pre-register component IDs.
        pre_register_components(app);
        DynamicScriptComponentPlugin.finish(app);
    }
}

/// Freezes the [`ScriptSchema`] when the app starts, after every plugin is built and finished: types and functions are
/// registered until then, see [`ScriptSchema::register_function`].
fn freeze_script_schema(world: &mut bevy_ecs::world::World) {
    for error in ScriptSchema::freeze(world) {
        error!("scripting: {error}");
    }
}

/// Register all types that need to be accessed via reflection
fn register_types(app: &mut App) {
    app.register_type::<ScriptValue>();
    app.register_type::<ScriptComponent>();
    app.register_type::<Language>();
    // lets scripts omit the optional `language` of callback events when constructing them
    app.register_type::<Option<Language>>();
    app.register_type_data::<Option<Language>, bevy_reflect::std_traits::ReflectDefault>();
    app.register_type::<event::CallbackLabel>();
    app.register_type::<event::Recipients>();
    app.register_type::<event::ScriptCallbackMessage>();
    app.register_type::<event::ScriptLifecycleMessage>();
    app.register_type::<event::ScriptAssetModifiedMessage>();
}

#[cfg(test)]
mod test {
    use bevy_asset::AssetPlugin;
    use bevy_ecs::prelude::*;
    use bevy_reflect::Reflect;

    use super::*;

    #[test]
    fn test_reflect_component_is_preregistered_in_app_finalize() {
        let mut app = App::new();

        app.add_plugins(AssetPlugin::default());

        #[derive(Component, Reflect)]
        #[reflect(Component)]
        struct Comp;

        app.register_type::<Comp>();

        assert!(app.world_mut().component_id::<Comp>().is_none());

        BMSScriptingInfrastructurePlugin.finish(&mut app);

        assert!(app.world_mut().component_id::<Comp>().is_some());
    }

    #[test]
    fn schema_is_frozen_before_other_startup_schedules() {
        #[derive(ScheduleLabel, Hash, Debug, Eq, PartialEq, Clone)]
        struct InitialStates;

        #[derive(Resource, Default)]
        struct Frozen(Vec<bool>);

        fn is_frozen(schema: Option<Res<ScriptSchema>>, mut frozen: ResMut<Frozen>) {
            frozen.0.push(schema.is_some());
        }

        // like `StatesPlugin`, which can be added before or after the scripting plugins
        fn add_initial_states(app: &mut App) {
            app.world_mut()
                .resource_mut::<MainScheduleOrder>()
                .insert_startup_before(bevy_app::PreStartup, InitialStates);
        }

        for states_first in [true, false] {
            let mut app = App::new();
            app.add_plugins((bevy_app::TaskPoolPlugin::default(), AssetPlugin::default()));
            if states_first {
                add_initial_states(&mut app);
            }
            app.add_plugins(BMSScriptingInfrastructurePlugin);
            if !states_first {
                add_initial_states(&mut app);
            }
            app.init_resource::<Frozen>()
                // added by the plugins of languages
                .init_resource::<ScriptComponentsChangeCache>()
                .add_message::<event::ScriptLifecycleMessage>()
                .add_systems(
                    FreezeScriptSchema,
                    is_frozen.before(ScriptingSystemSet::FreezeSchema),
                )
                .add_systems(InitialStates, is_frozen)
                .add_systems(bevy_app::PreStartup, is_frozen);

            app.world_mut().run_schedule(bevy_app::Main);

            assert_eq!(app.world().resource::<Frozen>().0, [false, true, true]);
        }
    }

    /// Bevy finds the loader of assets with a `.meta` by its type name, which every language's loader shares
    #[test]
    fn scripts_with_meta_files_keep_their_language() {
        use bevy_asset::{
            AssetServer, Assets,
            io::{
                AssetSourceBuilder, AssetSourceId,
                memory::{Dir, MemoryAssetReader},
            },
        };

        let root = Dir::default();
        for path in ["script.lua", "script.rn"] {
            let path = std::path::Path::new(path);
            root.insert_asset_text(path, "");
            root.insert_meta_text(
                path,
                r#"(
                    meta_format_version: "1.0",
                    asset: Load(
                        loader: "bevy_mod_scripting_asset::loader::ScriptAssetLoader",
                        settings: (language: None),
                    ),
                )"#,
            );
        }

        let mut app = App::new();
        app.register_asset_source(
            AssetSourceId::Default,
            AssetSourceBuilder::new(move || Box::new(MemoryAssetReader { root: root.clone() })),
        )
        .add_plugins((bevy_app::TaskPoolPlugin::default(), AssetPlugin::default()))
        .init_asset::<ScriptAsset>();
        let languages = [("lua", Language::Lua), ("rn", Language::Rune)];
        let all_extensions = AllLanguageExtensions::default().0;
        for language in languages.clone() {
            app.register_asset_loader(ScriptAssetLoader::new(
                Box::leak(Box::new(LanguageExtensions::new([language]))),
                all_extensions.clone(),
            ));
        }

        for (extension, language) in languages {
            let handle: Handle<ScriptAsset> = app
                .world()
                .resource::<AssetServer>()
                .load(format!("script.{extension}"));
            let loaded = (0..1000).find_map(|_| {
                app.update();
                std::thread::sleep(std::time::Duration::from_millis(1));
                let assets = app.world().resource::<Assets<ScriptAsset>>();
                assets.get(&handle).map(|script| script.language.clone())
            });
            assert_eq!(loaded, Some(language));
        }
    }

    #[test]
    fn test_own_messages_can_be_written_via_reflection() {
        use crate::event::{
            ScriptAssetModifiedMessage, ScriptCallbackMessage, ScriptLifecycleMessage,
        };
        use bevy_ecs::{
            message::{MessageCursor, Messages},
            reflect::ReflectMessage,
        };

        let mut app = App::new();
        app.add_plugins(AssetPlugin::default());
        app.add_message::<ScriptCallbackMessage>();
        register_types(&mut app);
        app.register_type::<event::CallbackLabel>();

        let registry = app.world().resource::<AppTypeRegistry>().clone();
        let registry = registry.read();

        for id in [
            std::any::TypeId::of::<ScriptCallbackMessage>(),
            std::any::TypeId::of::<ScriptLifecycleMessage>(),
            std::any::TypeId::of::<ScriptAssetModifiedMessage>(),
        ] {
            assert!(
                registry.get_type_data::<ReflectMessage>(id).is_some(),
                "missing ReflectMessage for {id:?}"
            );
        }

        let event = ScriptCallbackMessage::new_for_all_scripts(
            "on_reflected",
            vec![bevy_mod_scripting_bindings::ScriptValue::Integer(1)],
        );
        let reflect_message = registry
            .get_type_data::<ReflectMessage>(std::any::TypeId::of::<ScriptCallbackMessage>())
            .unwrap()
            .clone();
        reflect_message.write_message(app.world_mut(), &event, &registry);

        let messages = app.world().resource::<Messages<ScriptCallbackMessage>>();
        let mut cursor = MessageCursor::<ScriptCallbackMessage>::default();
        let read: Vec<_> = cursor.read(messages).collect();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].label.as_ref(), "on_reflected");
        assert_eq!(read[0].args.len(), 1);
    }
}
