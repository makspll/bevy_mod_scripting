//! Lua integration for bevy_mod_scripting, on `mlua-sys`. A draft: scripts load and can call the builtin functions
//! with nil, booleans, numbers and strings. Anything else, and calling scripts, is an error for now.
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
    let functions = world.script_schema()?.functions.clone();
    let mut vm = world.with_resource(|globals: &LuaGlobals| LuaVM::new(globals, functions))??;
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
    use bevy_mod_scripting_bindings::{
        CurrentScriptAttachment, FunctionScope, RegisteredFunction, ScriptSchema,
    };
    use bevy_mod_scripting_core::context::ScriptingLoader;
    use bevy_mod_scripting_world::WorldGuard;

    use super::*;

    const MB: usize = 1024 * 1024;

    #[test]
    fn scripts_load_and_call_functions() {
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
        let builtin = FunctionScope::Builtin;
        for function in [
            RegisteredFunction::new(builtin.clone(), "add", |a: i64, b: i64| a + b),
            RegisteredFunction::new(builtin.clone(), "echo", |value: ScriptValue| value),
            RegisteredFunction::new(builtin.clone(), "pair", || (1i64, "b".to_owned())),
            RegisteredFunction::new(builtin.clone(), "big", || "x".repeat(2 * MB)),
            RegisteredFunction::new(builtin, "panics", || -> i64 { panic!("oh no") }),
        ] {
            ScriptSchema::register_function(app.world_mut(), function).unwrap();
        }
        ScriptSchema::freeze(app.world_mut());

        let attachment = ScriptAttachment::StaticScript(Handle::default());
        let cache = WorldGuard::setup_cache(app.world(), CurrentScriptAttachment(None));
        let guard = WorldGuard::new_exclusive(app.world_mut(), cache);
        let load =
            |source: &str| LuaScriptingPlugin::load(&attachment, source.as_bytes(), guard.clone());
        let reload = |source: &str, vm: &mut LuaVM| {
            LuaScriptingPlugin::reload(&attachment, source.as_bytes(), vm, guard.clone())
        };
        assert!(load("print('hi')").is_err());

        let mut vm = load("assert(print == nil) x = 1").unwrap();
        reload("assert(x == 1)", &mut vm).unwrap();

        let calls = r#"
            assert(add(1, 2) == 3 and coroutine.wrap(add)(1, 2) == 3)
            for _, value in ipairs({ false, 1, 1.5, "text", "" }) do
                assert(echo(value) == value and math.type(echo(value)) == math.type(value))
            end
            assert(echo(nil) == nil)
            local a, b, c = pair()
            assert(a == 1 and b == "b" and c == nil)

            local function check_error(expected, ...)
                local ok, message = pcall(...)
                assert(not ok and message:find(expected, 1, true), message)
            end
            check_error("add: ", add, 1, "x")
            check_error("add: ", add, 1)
            check_error("a Lua table can't be passed to Rust yet", echo, {})
            check_error("isn't valid UTF-8", echo, "\xff")
            check_error("panics: panicked: oh no", panics)
            check_error(":20: add: ", function()
                add()
            end)
        "#;
        reload(calls, &mut vm).unwrap();

        // functions can go over the limit, the script fails at its next allocation
        vm.set_memory_limit(Some(MB));
        reload("assert(#big() == 2 * 1024 * 1024)", &mut vm).unwrap();
        let error = reload("local text = big() .. 'x'", &mut vm).unwrap_err();
        assert!(error.to_string().contains("not enough memory"), "{error}");
    }
}
