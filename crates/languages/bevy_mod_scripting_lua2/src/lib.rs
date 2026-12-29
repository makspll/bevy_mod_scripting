//! Lua integration for bevy_mod_scripting, on `mlua-sys`. A draft: scripts load, but have no bindings, and calling them
//! is an error for now.
#![cfg(feature = "lua54")]

mod globals;
mod stack;
mod vm;

pub use globals::LuaGlobals;
pub use vm::LuaVM;

use bevy_app::{App, Plugin};
use bevy_ecs::world::WorldId;
use bevy_mod_scripting_asset::Language;
use bevy_mod_scripting_bindings::{InteropError, ScriptValue, WorldExtensions};
use bevy_mod_scripting_core::{
    IntoScriptPluginParams, ScriptingPlugin,
    config::{GetPluginThreadConfig, ScriptingPluginConfiguration},
    context::{ContextLoadFn, ContextReloadFn},
    event::CallbackLabel,
    handler::HandlerFn,
    make_plugin_config_static,
    script::ContextPolicy,
};
use bevy_mod_scripting_script::ScriptAttachment;
use bevy_mod_scripting_world::ThreadWorldContainer;

make_plugin_config_static!(LuaScriptingPlugin);

/// Adds Lua scripting to an app. Replaces the plugin of `bevy_mod_scripting_lua`, don't add both.
pub struct LuaScriptingPlugin {
    /// The internal scripting plugin
    pub scripting_plugin: ScriptingPlugin<Self>,
    /// Lua's own globals scripts can use
    pub globals: LuaGlobals,
}

impl Default for LuaScriptingPlugin {
    fn default() -> Self {
        Self {
            scripting_plugin: ScriptingPlugin {
                runtime_initializers: vec![],
                supported_extensions: vec!["lua", "luau"],
                context_initializers: vec![],
                context_pre_handling_initializers: vec![],
                context_policy: ContextPolicy::default(),
                emit_responses: false,
                processing_pipeline_plugin: Default::default(),
            },
            globals: LuaGlobals::default(),
        }
    }
}

impl AsMut<ScriptingPlugin<Self>> for LuaScriptingPlugin {
    fn as_mut(&mut self) -> &mut ScriptingPlugin<Self> {
        &mut self.scripting_plugin
    }
}

impl Plugin for LuaScriptingPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(self.globals.clone());
        self.scripting_plugin.build(app);
    }

    fn finish(&self, app: &mut App) {
        self.scripting_plugin.finish(app);
    }
}

impl IntoScriptPluginParams for LuaScriptingPlugin {
    type C = LuaVM;
    type R = ();
    const LANGUAGE: Language = Language::Lua;

    fn build_runtime() -> Self::R {}

    fn handler() -> HandlerFn<Self> {
        handle
    }

    fn context_loader() -> ContextLoadFn<Self> {
        load
    }

    fn context_reloader() -> ContextReloadFn<Self> {
        reload
    }
}

fn load(
    attachment: &ScriptAttachment,
    content: &[u8],
    world_id: WorldId,
) -> Result<LuaVM, InteropError> {
    let world = ThreadWorldContainer::try_get_context()?.world;
    let mut vm = world.with_resource(LuaVM::new)??;
    reload(attachment, content, &mut vm, world_id)?;
    Ok(vm)
}

/// Runs the script in its VM, which keeps the globals of the previous version.
fn reload(
    attachment: &ScriptAttachment,
    content: &[u8],
    vm: &mut LuaVM,
    world_id: WorldId,
) -> Result<(), InteropError> {
    let config = LuaScriptingPlugin::readonly_configuration(world_id);
    let initializers = config.context_initialization_callbacks.iter();
    for initialize in initializers.chain(config.pre_handling_callbacks) {
        initialize(attachment, vm)?;
    }
    let name = match attachment.script().path() {
        Some(path) => path.to_string(),
        None => attachment.to_string(),
    };
    vm.exec(&name, content)
}

fn handle(
    _args: Vec<ScriptValue>,
    _attachment: &ScriptAttachment,
    _callback: &CallbackLabel,
    _vm: &mut LuaVM,
    _world_id: WorldId,
) -> Result<ScriptValue, InteropError> {
    Err(InteropError::str(
        "bevy_mod_scripting_lua2: calling a script is not implemented yet",
    ))
}

#[cfg(test)]
mod test {
    use bevy_app::TaskPoolPlugin;
    use bevy_asset::{AssetPlugin, Handle};
    use bevy_mod_scripting_bindings::CurrentScriptAttachment;
    use bevy_mod_scripting_core::context::ScriptingLoader;
    use bevy_mod_scripting_world::WorldGuard;

    use super::*;

    #[test]
    fn scripts_load_with_the_globals_of_the_plugin() {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            LuaScriptingPlugin {
                globals: LuaGlobals::default().deny("print"),
                ..Default::default()
            },
        ));
        app.finish();

        let attachment = ScriptAttachment::StaticScript(Handle::default());
        let cache = WorldGuard::setup_cache(app.world(), CurrentScriptAttachment(None));
        let guard = WorldGuard::new_exclusive(app.world_mut(), cache);
        let load =
            |source: &str| LuaScriptingPlugin::load(&attachment, source.as_bytes(), guard.clone());
        assert!(load("print('hi')").is_err());

        let mut vm = load("assert(print == nil) x = 1").unwrap();
        LuaScriptingPlugin::reload(&attachment, b"assert(x == 1)", &mut vm, guard.clone()).unwrap();
    }
}
