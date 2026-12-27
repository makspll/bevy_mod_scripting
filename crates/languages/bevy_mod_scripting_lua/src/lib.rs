//! Lua integration for the bevy_mod_scripting system.
use std::{
    ops::{Deref, DerefMut},
    sync::Arc,
};

use ::bevy_app::Plugin;
use bevy_app::App;
use bevy_asset::AssetPath;
use bevy_ecs::world::{Mut, WorldId};
use bevy_log::trace;
use bevy_mod_scripting_asset::Language;
use bevy_mod_scripting_bindings::{FunctionScope, InteropError, ScriptValue, WorldExtensions};
use bevy_mod_scripting_core::{
    IntoScriptPluginParams, ScriptingPlugin,
    callbacks::ScriptCallbacks,
    config::{GetPluginThreadConfig, ScriptingPluginConfiguration},
    event::CallbackLabel,
    make_plugin_config_static,
    script::ContextPolicy,
};
use bevy_mod_scripting_script::ScriptAttachment;
use bevy_mod_scripting_world::ThreadWorldContainer;
use bindings::{
    reference::{in_callback, schema_of, with_frame},
    script_value::{LuaFunctionCache, from_lua, into_lua, member_function},
};
pub use mlua;
use mlua::{Function, Lua, MultiValue, Value};

/// Bindings for lua.
pub mod bindings;

make_plugin_config_static!(LuaScriptingPlugin);

/// A newtype around a lua context.
#[derive(Debug, Clone)]
pub struct LuaContext(Lua);

impl Deref for LuaContext {
    type Target = Lua;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for LuaContext {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl IntoScriptPluginParams for LuaScriptingPlugin {
    type C = LuaContext;
    type R = ();
    const LANGUAGE: Language = Language::Lua;

    fn build_runtime() -> Self::R {}

    fn handler() -> bevy_mod_scripting_core::handler::HandlerFn<Self> {
        lua_handler
    }

    fn context_loader() -> bevy_mod_scripting_core::context::ContextLoadFn<Self> {
        lua_context_load
    }

    fn context_reloader() -> bevy_mod_scripting_core::context::ContextReloadFn<Self> {
        lua_context_reload
    }
}

// necessary for automatic config goodies
impl AsMut<ScriptingPlugin<Self>> for LuaScriptingPlugin {
    fn as_mut(&mut self) -> &mut ScriptingPlugin<LuaScriptingPlugin> {
        &mut self.scripting_plugin
    }
}

/// The lua scripting plugin. Used to add lua scripting to a bevy app within the context of the BMS framework.
pub struct LuaScriptingPlugin {
    /// The internal scripting plugin
    pub scripting_plugin: ScriptingPlugin<Self>,
}

fn register_plugin_globals(lua: &mut Lua) -> Result<(), mlua::Error> {
    lua.globals().set(
        "register_callback",
        lua.create_function(|_lua: &Lua, (callback, func): (String, Function)| {
            let thread_ctxt =
                ThreadWorldContainer::try_get_context().map_err(IntoMluaError::to_lua_error)?;
            let world = thread_ctxt.world;
            let attachment = world.current_attachment().0.ok_or_else(|| {
                mlua::Error::external(
                    "Cannot register callback, missing script attachment context.",
                )
            })?;

            world
                .with_resource_mut(|res: Mut<ScriptCallbacks<LuaScriptingPlugin>>| {
                    let mut callbacks = res.callbacks.write();
                    callbacks.insert(
                        (attachment.clone(), callback),
                        Arc::new(
                            move |args: Vec<ScriptValue>,
                                  lua: &mut LuaContext,
                                  world_id: WorldId| {
                                let pre_handling_callbacks =
                                    LuaScriptingPlugin::readonly_configuration(world_id)
                                        .pre_handling_callbacks;

                                pre_handling_callbacks
                                    .iter()
                                    .try_for_each(|init| init(&attachment, lua))?;

                                let args = args
                                    .into_iter()
                                    .map(|arg| into_lua(lua, arg))
                                    .collect::<Result<MultiValue, _>>()?;

                                from_lua(
                                    &func
                                        .call::<Value>(args)
                                        .map_err(IntoInteropError::to_bms_error)?,
                                )
                            },
                        ),
                    )
                })
                .map_err(mlua::Error::external)?;
            Ok(())
        })?,
    )?;
    Ok(())
}

impl Default for LuaScriptingPlugin {
    fn default() -> Self {
        LuaScriptingPlugin {
            scripting_plugin: ScriptingPlugin {
                runtime_initializers: Vec::default(),
                supported_extensions: vec!["lua", "luau"],
                // the builtins are the only globals, everything else is imported from namespaces
                context_initializers: vec![|_script_id, context| {
                    with_frame(|_, script_schema| {
                        let functions = &schema_of(script_schema)?.functions;
                        for (name, id) in functions.in_scope(&FunctionScope::Builtin) {
                            let function = member_function(context, functions, id, None)?;
                            context
                                .globals()
                                .set(name.to_string(), function)
                                .map_err(IntoInteropError::to_bms_error)?;
                        }
                        Ok(())
                    })?;
                    register_plugin_globals(context).map_err(IntoInteropError::to_bms_error)?;
                    Ok(())
                }],
                // the running script's entity and handle are looked up when needed, see `bms.current_entity()`
                context_pre_handling_initializers: vec![],
                language: Language::Lua,
                context_policy: ContextPolicy::default(),
                emit_responses: false,
                processing_pipeline_plugin: Default::default(),
            },
        }
    }
}

impl Plugin for LuaScriptingPlugin {
    fn build(&self, app: &mut App) {
        self.scripting_plugin.build(app);
    }

    fn finish(&self, app: &mut App) {
        self.scripting_plugin.finish(app);
    }
}

fn load_lua_content_into_context(
    context: &mut LuaContext,
    context_key: &ScriptAttachment,
    content: &[u8],
    world_id: WorldId,
) -> Result<(), InteropError> {
    let config = LuaScriptingPlugin::readonly_configuration(world_id);
    let initializers = config.context_initialization_callbacks;
    let pre_handling_initializers = config.pre_handling_callbacks;
    initializers
        .iter()
        .try_for_each(|init| init(context_key, context))?;

    pre_handling_initializers
        .iter()
        .try_for_each(|init| init(context_key, context))?;

    in_callback(|| {
        context
            .load(content)
            .exec()
            .map_err(IntoInteropError::to_bms_error)
    })?;

    Ok(())
}

/// App data which can be retrieved via [`mlua::Lua::app_data_ref`], containing some metadata about scripts present
#[derive(Default, Debug)]
pub struct LuaContextAppData {
    /// the asset path of the script loaded last if this is a shared context, or the only script if it's not.
    pub last_loaded_script_name: Option<AssetPath<'static>>,
}

#[profiling::function]
/// Load a lua context from a script
pub fn lua_context_load(
    context_key: &ScriptAttachment,
    content: &[u8],
    world_id: WorldId,
) -> Result<LuaContext, InteropError> {
    #[cfg(feature = "unsafe_lua_modules")]
    let mut context = LuaContext(unsafe { Lua::unsafe_new() });
    #[cfg(not(feature = "unsafe_lua_modules"))]
    let mut context = LuaContext(Lua::new());

    context.set_app_data(LuaContextAppData {
        last_loaded_script_name: context_key.script().path().cloned(),
    });
    context.set_app_data(LuaFunctionCache::default());

    // some Lua versions seed `math.random` randomly per state, use a fixed seed so scripts are deterministic by default
    context
        .globals()
        .get::<mlua::Table>("math")
        .and_then(|math| math.get::<mlua::Function>("randomseed"))
        .and_then(|randomseed| randomseed.call::<()>(0))
        .map_err(IntoInteropError::to_bms_error)?;

    load_lua_content_into_context(&mut context, context_key, content, world_id)?;
    Ok(context)
}

#[profiling::function]
/// Reload a lua context from a script
pub fn lua_context_reload(
    context_key: &ScriptAttachment,
    content: &[u8],
    old_ctxt: &mut LuaContext,
    world_id: WorldId,
) -> Result<(), InteropError> {
    load_lua_content_into_context(old_ctxt, context_key, content, world_id)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
#[profiling::function]
/// The lua handler for events
pub fn lua_handler(
    args: Vec<ScriptValue>,
    context_key: &ScriptAttachment,
    callback_label: &CallbackLabel,
    context: &mut LuaContext,
    world_id: WorldId,
) -> Result<ScriptValue, InteropError> {
    let config = LuaScriptingPlugin::readonly_configuration(world_id);

    config
        .pre_handling_callbacks
        .iter()
        .try_for_each(|init| init(context_key, context))?;

    let handler: Function = match context.globals().raw_get(callback_label.as_ref()) {
        Ok(handler) => handler,
        // not subscribed to this event type
        Err(_) => {
            trace!(
                "Context {} is not subscribed to callback {}",
                context_key,
                callback_label.as_ref()
            );
            return Ok(ScriptValue::Unit);
        }
    };

    let input = args
        .into_iter()
        .map(|arg| into_lua(context, arg))
        .collect::<Result<MultiValue, _>>()?;

    let out = in_callback(|| {
        handler
            .call::<Value>(input)
            .map_err(IntoInteropError::to_bms_error)
    })?;

    from_lua(&out)
}

/// A trait to convert between mlua::Error and InteropError
pub trait IntoInteropError {
    /// Convert into InteropError
    fn to_bms_error(self) -> InteropError;
}

impl IntoInteropError for mlua::Error {
    fn to_bms_error(self) -> InteropError {
        match self {
            mlua::Error::CallbackError { traceback, cause }
                if matches!(cause.as_ref(), mlua::Error::ExternalError(_)) =>
            {
                let inner = cause.deref().clone();
                inner.to_bms_error().with_context(traceback)
            }
            // a busy context is retried by the caller, which tells it apart by its kind
            mlua::Error::ExternalError(ref error)
                if error
                    .downcast_ref::<InteropError>()
                    .is_some_and(InteropError::is_context_busy) =>
            {
                InteropError::context_busy(error.to_string())
            }
            e => InteropError::external(e),
        }
    }
}

/// A trait to convert between InteropError and mlua::Error
pub trait IntoMluaError {
    /// Convert into mlua::Error
    fn to_lua_error(self) -> mlua::Error;
}

impl<T: Into<InteropError>> IntoMluaError for T {
    fn to_lua_error(self) -> mlua::Error {
        let error: InteropError = self.into();
        mlua::Error::external(error)
    }
}

#[cfg(test)]
mod test {
    use ::bevy_asset::Handle;
    use bevy_ecs::entity::Entity;
    use bevy_mod_scripting_asset::LanguageExtensions;

    use super::*;

    #[test]
    fn test_reload_doesnt_overwrite_old_context() {
        let lua = Lua::new();
        let mut old_ctxt = LuaContext(lua.clone());
        let handle = Handle::default();
        let context_key = ScriptAttachment::EntityScript(Entity::from_raw_u32(1).unwrap(), handle);
        let world_id = WorldId::new().unwrap();
        LuaScriptingPlugin::set_world_local_config(
            world_id,
            ScriptingPluginConfiguration {
                pre_handling_callbacks: &[],
                context_initialization_callbacks: &[],
                emit_responses: false,
                runtime: &(),
                language_extensions: Box::leak(Box::new(LanguageExtensions::default())),
            },
        );
        lua_context_load(
            &context_key,
            "function hello_world_from_first_load()

            end"
            .as_bytes(),
            world_id,
        )
        .unwrap();

        lua_context_reload(
            &context_key,
            "function hello_world_from_second_load()

            end"
            .as_bytes(),
            &mut old_ctxt,
            world_id,
        )
        .unwrap();

        // assert both functions exist in globals
        let globals = lua.globals();
        assert!(globals.get::<Value>("hello_world_from_first_load").is_ok());
        assert!(globals.get::<Value>("hello_world_from_second_load").is_ok());
    }

    #[test]
    fn math_random_is_seeded_the_same_in_every_context() {
        let context_key = ScriptAttachment::StaticScript(Handle::default());
        let world_id = WorldId::new().unwrap();
        LuaScriptingPlugin::set_world_local_config(
            world_id,
            ScriptingPluginConfiguration {
                pre_handling_callbacks: &[],
                context_initialization_callbacks: &[],
                emit_responses: false,
                runtime: &(),
                language_extensions: Box::leak(Box::new(LanguageExtensions::default())),
            },
        );
        let first_random = || {
            let context = lua_context_load(&context_key, b"", world_id).unwrap();
            context.load("return math.random()").eval::<f64>().unwrap()
        };
        assert_eq!(first_random(), first_random());
    }

    /// Values allocated for scripts are freed with their last reference, which can be a userdata collected by Lua,
    /// freeing Lua values held by the allocated value from inside Lua's garbage collector.
    #[test]
    fn allocated_values_holding_lua_values_can_be_freed_by_lua_gc() {
        use bevy_ecs::{reflect::AppTypeRegistry, world::World};
        use bevy_mod_scripting_bindings::{ReflectReference, ScriptSchema};
        use bindings::reference::LuaReflectReference;
        use mlua::IntoLua;

        let mut world = World::default();
        world
            .get_resource_or_init::<AppTypeRegistry>()
            .write()
            .register::<ScriptValue>();
        ScriptSchema::freeze(&mut world);
        let schema = world.resource::<ScriptSchema>().schema.clone();

        let lua = Lua::new();
        // dropped with the Lua function, which our value must release first
        let alive = std::sync::Arc::new(());
        for _ in 0..100 {
            // a value holding a Lua function, only referenced from a Lua userdata
            let captured = alive.clone();
            let function = lua
                .create_function(move |_, ()| Ok(std::sync::Arc::strong_count(&captured)))
                .unwrap();
            let value = from_lua(&Value::Function(function)).unwrap();
            let reference = ReflectReference::allocated(value, &schema).unwrap();
            let userdata = LuaReflectReference(reference).into_lua(&lua).unwrap();
            lua.globals().set("held", userdata).unwrap();
            lua.globals().set("held", Value::Nil).unwrap();
            lua.gc_collect().unwrap();
            lua.gc_collect().unwrap();
        }
        lua.gc_collect().unwrap();
        // every value and Lua function was freed
        assert_eq!(std::sync::Arc::strong_count(&alive), 1);
        // the state still works
        assert_eq!(lua.load("return 1 + 1").eval::<i64>().unwrap(), 2);
    }
}
