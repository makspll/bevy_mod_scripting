//! Lua integration for bevy_mod_scripting, on `mlua-sys`. A draft: scripts and Rust can call each other with nil, booleans,
//! numbers, strings, tables and functions. References, types and enum variants are errors for now.
#![cfg(feature = "lua54")]

mod function;
mod globals;
mod stack;
mod vm;

pub use globals::LuaGlobals;
pub use vm::LuaVM;

use bevy_app::{App, Plugin};
use bevy_ecs::world::WorldId;
use bevy_mod_scripting_asset::Language;
use bevy_mod_scripting_bindings::{
    Args, FunctionScope, InteropError, IntoCallable, Sink, WorldExtensions,
};
use bevy_mod_scripting_core::{
    IntoScriptPluginParams, ScriptingPlugin,
    config::{GetPluginThreadConfig, ScriptingPluginConfiguration},
    context::{ContextLoadFn, ContextReloadFn},
    event::CallbackLabel,
    handler::HandlerFn,
    make_plugin_config_static,
    script::{ContextPolicy, ScriptContexts},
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
    let schema = world.script_schema()?;
    let contexts = world.with_resource(ScriptContexts::<LuaScriptingPlugin>::clone)?;
    let mut vm = world.with_resource(|globals: &LuaGlobals| LuaVM::new(globals, &contexts))??;
    for (name, id) in schema.functions.in_scope(&FunctionScope::Builtin) {
        if let Some(function) = schema.functions.get(id) {
            vm.set_global_function(name, function.callable.clone())?;
        }
    }
    let register_callback = function::register_callback.into_callable();
    register_callback.resolve(&schema.schema)?;
    vm.set_global_function("register_callback", register_callback)?;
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

/// Calls the script's global function named like the callback, if it has one.
fn handle(
    args: &dyn Args,
    attachment: &ScriptAttachment,
    callback: &CallbackLabel,
    vm: &mut LuaVM,
    world_id: WorldId,
    result: &mut dyn Sink,
) -> Result<(), InteropError> {
    pre_handle(attachment, vm, world_id)?;
    vm.call(attachment, callback.as_ref(), args, result)
}

/// Runs the initializers which come before every call into a script.
fn pre_handle(
    attachment: &ScriptAttachment,
    vm: &mut LuaVM,
    world_id: WorldId,
) -> Result<(), InteropError> {
    let config = LuaScriptingPlugin::readonly_configuration(world_id);
    for initialize in config.pre_handling_callbacks {
        initialize(attachment, vm)?;
    }
    Ok(())
}

#[cfg(test)]
mod test {
    use std::{any::TypeId, sync::Arc};

    use bevy_app::TaskPoolPlugin;
    use bevy_asset::{AssetPlugin, Handle};
    use bevy_mod_scripting_bindings::{
        Arg, Callable, CurrentScriptAttachment, EnumVariantRef, Frame, FunctionCallContext,
        FunctionGroup, Receiver, RegisteredFunction, Rest, ScriptSchema, ScriptValue,
        ScriptValueArgs, TypeIndex, builtins::builtins,
    };
    use bevy_mod_scripting_core::{
        callbacks::ScriptCallbacks, context::ScriptingLoader, handler::ScriptingHandler,
        script::Context,
    };
    use bevy_mod_scripting_world::WorldGuard;
    use parking_lot::Mutex;

    use super::*;

    const MB: usize = 1024 * 1024;

    enum OnTypes {}
    enum OnVariants {}

    fn app(functions: impl IntoIterator<Item = RegisteredFunction>) -> App {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            LuaScriptingPlugin {
                globals: LuaGlobals::default().deny("print"),
                ..Default::default()
            },
        ));
        app.register_type::<Option<i64>>();
        app.finish();
        for (marker, receiver) in [
            (TypeId::of::<OnTypes>(), Receiver::Type),
            (TypeId::of::<OnVariants>(), Receiver::Variant),
        ] {
            let group = FunctionGroup {
                name: "test".into(),
                receiver,
                applies_to: None,
                docs: None,
            };
            ScriptSchema::register_group(app.world_mut(), marker, group).unwrap();
        }
        for function in builtins().into_iter().chain(functions) {
            ScriptSchema::register_function(app.world_mut(), function).unwrap();
        }
        ScriptSchema::freeze(app.world_mut());
        app
    }

    fn adder(ctxt: FunctionCallContext, a: i64) -> Result<Arc<dyn Callable>, InteropError> {
        let add = (move |b: i64| a + b).into_callable();
        add.resolve(ctxt.schema()?)?;
        Ok(add)
    }

    fn assert_same(value: ScriptValue, expected: ScriptValue) {
        assert_eq!(format!("{value:?}"), format!("{expected:?}"));
    }

    #[test]
    fn scripts_load_and_call_functions() {
        let builtin = FunctionScope::Builtin;
        let mut app = app([
            RegisteredFunction::new(builtin.clone(), "add", |a: i64, b: i64| a + b),
            RegisteredFunction::new(builtin.clone(), "echo", |value: ScriptValue| value),
            RegisteredFunction::new(builtin.clone(), "pair", || (1i64, "b".to_owned())),
            RegisteredFunction::new(builtin.clone(), "big", || "x".repeat(2 * MB)),
            RegisteredFunction::new(builtin.clone(), "panics", || -> i64 { panic!("oh no") }),
            RegisteredFunction::new(builtin.clone(), "map", |keys: Vec<ScriptValue>| {
                let entries = keys.into_iter().map(|key| (key, ScriptValue::Bool(true)));
                ScriptValue::Map(entries.collect())
            }),
            RegisteredFunction::new(builtin, "adder", adder),
            RegisteredFunction::new(
                FunctionScope::OnType(TypeId::of::<Option<i64>>()),
                "double",
                |a: i64| a * 2,
            ),
            RegisteredFunction::new(
                FunctionScope::Group(TypeId::of::<OnTypes>()),
                "itself",
                |itself: TypeIndex, value: i64| (itself, value),
            ),
            RegisteredFunction::new(
                FunctionScope::Group(TypeId::of::<OnVariants>()),
                "itself",
                |itself: EnumVariantRef, value: i64| (itself, value),
            ),
        ]);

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
            for _, value in ipairs({ false, 1, 1.5, "a\0b", "" }) do
                assert(echo(value) == value and math.type(echo(value)) == math.type(value))
            end
            assert(echo(nil) == nil)
            local a, b, c = pair()
            assert(a == 1 and b == "b" and c == nil)

            local function check_error(expected, ...)
                local ok, message = pcall(...)
                assert(not ok and message:find(expected, 1, true), message)
            end
            check_error("argument 1: expected i64", add, 1, "x")
            check_error("expected 2 arguments, received 1", add, 1)
            check_error("a Lua thread can't be passed to Rust yet", echo, coroutine.create(echo))
            check_error("isn't valid UTF-8", echo, "\xff")
            check_error("panicked: oh no", panics)
            check_error(":20: add: expected 2 arguments", function()
                add()
            end)
            local namespace = { sum = add }
            check_error("sum: expected 2 arguments", function() namespace.sum() end)
            check_error("sum: argument 0: expected i64", function() namespace:sum() end)

            local function same(a, b)
                if type(a) ~= "table" then return a == b end
                for k, v in pairs(a) do if not same(v, b[k]) then return false end end
                for k in pairs(b) do if a[k] == nil then return false end end
                return true
            end
            for _, value in ipairs({ {}, { 1, "a", { 2.5, { true } } }, { a = { b = { 1 } }, c = "d" }, { [5] = 1, [-1] = 2 } }) do
                assert(same(echo(value), value))
            end
            local long = {}
            for i = 1, 1000 do long[i] = { i } end
            assert(same(echo(long), long))
            local cyclic, deep = {}, {}
            cyclic[1] = cyclic
            check_error("is the table cyclic?", echo, cyclic)
            for _ = 1, 100 do deep = { deep } end
            assert(same(echo(deep), deep))
            assert(map({ "a", 1 }).a and map({ "a", 1 })[1])
            check_error("can't be keys", map, { 0 / 0 })

            -- its own functions come back as themselves, Rust's are garbage collected
            assert(echo(same) == same and echo({ same })[1] == same)
            assert(adder(1)(2) == 3)
            assert(echo(adder(1))(2) == 3)
            check_error("i64", adder(1), "x")
            for i = 1, 10000 do adder(i) end

            local Option = import_namespace("core")["Option<i64>"]
            assert(Option == import_namespace("core")["Option<i64>"] and echo(Option) == Option)
            assert(echo({ Option.None })[1] == Option.None and Option.None ~= Option.Some)
            assert(Option.double(2) == 4)
            for _, value in ipairs({ Option, Option.Some }) do
                local itself, two = value.itself(2)
                assert(itself == value and two == 2)
            end
            check_error('no member "doubel" on ', function() Option.doubel(2) end)
            check_error('no member "double" on ', function() Option.None.double(2) end)
            check_error("itself: expected 2 arguments", function() Option.itself() end)
            assert(getmetatable(Option) == false and tostring(Option):find("Option<", 1, true))
        "#;
        reload(calls, &mut vm).unwrap();

        let call = |name: &str, args: Vec<ScriptValue>, vm: &mut LuaVM| {
            let callback = CallbackLabel::from(name);
            WorldGuard::with_existing_static_guard(guard.clone(), |world| {
                let (args, mut result) = (ScriptValueArgs(&args), ScriptValue::Unit);
                handle(&args, &attachment, &callback, vm, world.id(), &mut result)?;
                Ok::<_, InteropError>(result)
            })
        };
        let callbacks = r#"
            function on_sum(...)
                local sum = 0
                for _, value in ipairs({ ... }) do sum = add(sum, value) end
                return sum, "ignored"
            end
            function on_error() error("oops") end
            function on_table(table) return table end
            function on_thread() return coroutine.create(on_error) end
            on_number = 1
        "#;
        reload(callbacks, &mut vm).unwrap();
        // more arguments than Lua has room for by default
        let result = call("on_sum", vec![ScriptValue::Integer(2); 100], &mut vm);
        assert!(matches!(result, Ok(ScriptValue::Integer(200))));
        for not_a_function in ["on_missing", "on_number"] {
            let result = call(not_a_function, vec![], &mut vm);
            assert!(matches!(result, Ok(ScriptValue::Unit)));
        }
        let list = ScriptValue::List(vec![ScriptValue::Integer(1), ScriptValue::Bool(true)]);
        let result = call("on_table", vec![list.clone()], &mut vm);
        assert_same(result.unwrap(), list.clone());
        for (name, args, expected) in [
            ("on_error", vec![], "oops"),
            (
                "on_thread",
                vec![],
                "a Lua thread can't be passed to Rust yet",
            ),
            ("on_sum", vec![list], "add: argument 1: expected i64"),
        ] {
            let error = call(name, args, &mut vm).unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
            assert_eq!(vm.stack_len(), 0);
        }

        // functions can go over the limit, the script fails at its next allocation
        vm.set_memory_limit(Some(MB));
        reload("assert(#big() == 2 * 1024 * 1024)", &mut vm).unwrap();
        let error = reload("local text = big() .. 'x'", &mut vm).unwrap_err();
        assert!(error.to_string().contains("not enough memory"), "{error}");
    }

    /// Calls its second argument for each element of the first
    struct CallsWhileReading;

    impl Callable for CallsWhileReading {
        fn call(
            &self,
            frame: &Frame<'_>,
            args: &dyn Args,
            _: &mut dyn Sink,
        ) -> Result<(), InteropError> {
            args.with_arg(0, &mut |table| {
                let Arg::Table(table) = table else {
                    return Ok(());
                };
                table.for_each(&mut |_, _| {
                    args.with_arg(1, &mut |function| match function {
                        Arg::Function(function) => {
                            function.call(frame, &ScriptValueArgs(&[]), &mut ScriptValue::Unit)
                        }
                        _ => Ok(()),
                    })
                })
            })
        }
    }

    #[test]
    fn kept_functions_run_in_their_script() {
        type Function = Arc<dyn Callable>;
        type Values = Rest<ScriptValue>;

        fn call(
            ctxt: FunctionCallContext,
            function: Function,
            args: Values,
        ) -> Result<ScriptValue, InteropError> {
            let mut result = ScriptValue::Unit;
            function.call(ctxt.frame(), &ScriptValueArgs(&args.0), &mut result)?;
            Ok(result)
        }

        let kept = Arc::new(Mutex::new(None::<Function>));
        let (keep, get) = (kept.clone(), kept.clone());
        let builtin = FunctionScope::Builtin;
        let mut app = app([
            RegisteredFunction::new(builtin.clone(), "call", call),
            RegisteredFunction::new(builtin.clone(), "keep", move |function: Function| {
                *keep.lock() = Some(function);
            }),
            RegisteredFunction::new(builtin.clone(), "kept", move || get.lock().clone().unwrap()),
            RegisteredFunction::new(
                builtin.clone(),
                "script",
                |ctxt: FunctionCallContext| -> Result<String, InteropError> {
                    let script = ctxt.world()?.current_attachment().0;
                    Ok(script.map(|script| script.to_string()).unwrap_or_default())
                },
            ),
            RegisteredFunction::new(builtin, "reader", || {
                Arc::new(CallsWhileReading) as Arc<dyn Callable>
            }),
        ]);

        let entities = [(); 2].map(|_| app.world_mut().spawn_empty().id());
        let [a, b] = entities.map(|e| ScriptAttachment::EntityScript(e, Handle::default()));
        let contexts = app
            .world()
            .resource::<ScriptContexts<LuaScriptingPlugin>>()
            .clone();
        let callbacks = app
            .world()
            .resource::<ScriptCallbacks<LuaScriptingPlugin>>()
            .clone();
        let cache = WorldGuard::setup_cache(app.world(), CurrentScriptAttachment(None));
        let guard = WorldGuard::new_exclusive(app.world_mut(), cache);

        let load = |attachment: &ScriptAttachment, source: &str| {
            let vm = LuaScriptingPlugin::load(attachment, source.as_bytes(), guard.clone())?;
            let vm = Arc::new(Mutex::new(vm));
            let context = Context::LoadedAndActive(vm.clone());
            let inserted = contexts.write().insert(attachment.clone(), context);
            assert!(inserted.is_ok());
            Ok::<_, InteropError>(vm)
        };
        let run = |attachment: &ScriptAttachment, vm: &Arc<Mutex<LuaVM>>, callback: &str| {
            let result = LuaScriptingPlugin::handle(
                &ScriptValueArgs(&[]),
                attachment,
                &callback.into(),
                vm,
                callbacks.clone(),
                guard.clone(),
            );
            assert_eq!(vm.lock().stack_len(), 0);
            result
        };

        let source_a = r#"
            local me, count = script(), 0
            function count_up(n)
                assert(script() == me)
                count = count + (n or 1)
                return count, "second"
            end
            keep(count_up)
            assert(kept() == count_up)

            -- while it runs: directly, in a coroutine, failing, and recursing until Lua gives up
            local first, second = call(count_up)
            assert(first == 1 and second == "second")
            assert(coroutine.wrap(function() return (call(count_up)) end)() == 2)
            local ok, message = pcall(call, function() error("oops") end)
            assert(not ok and message:find("oops", 1, true), message)
            local function recurse() return call(recurse) end
            ok, message = pcall(recurse)
            assert(not ok and message:find("stack overflow", 1, true), message)
            assert(call(function(...) return select('#', ...) end, 1, nil, 3) == 3)

            local read, t = 0, { a = 1, b = 2, c = 3 }
            reader()(t, function() read = read + 1 end)
            assert(read == 3)
            ok, message = pcall(reader(), t, function()
                for key in pairs(t) do t[key] = nil end
                for i = 1, 100 do t[i] = i end
            end)
            assert(not ok and message:find("a table was changed", 1, true), message)

            register_callback("on_count", function() return count_up(100) end)
            function on_count() error("replaced") end
            assert(not pcall(register_callback, "on_count"))
            export_namespace("script.a", "count", "on_count")
            function on_keep_other() keep(function(f) return f() end) end
        "#;
        let vm_a = load(&a, source_a).unwrap();
        let source_b = r#"
            local me, count_up = script(), kept()
            function on_through_core()
                local n = count_up()
                assert(script() == me)
                return n
            end
            function on_import() return import_namespace("script.a").count() end
            -- waits for a, which calls back into this script
            function on_callback() return kept()(function() return script() == me end) end
        "#;
        let vm_b = load(&b, source_b).unwrap();

        let integer = ScriptValue::Integer;
        // through core, as a isn't entered
        assert_same(run(&b, &vm_b, "on_through_core").unwrap(), integer(3));
        assert_same(run(&a, &vm_a, "on_count").unwrap(), integer(103));
        assert_same(run(&b, &vm_b, "on_import").unwrap(), integer(203));

        let count_up = kept.lock().take().unwrap();
        let count = |world: Option<WorldGuard>| {
            let mut result = ScriptValue::Unit;
            let args = ScriptValueArgs(&[ScriptValue::Integer(1)]);
            let called = match world {
                Some(world) => {
                    let schema = world.script_schema()?;
                    let frame = schema.frame(world.clone(), Language::Lua)?;
                    count_up.call(&frame, &args, &mut result)
                }
                None => count_up.call(&Frame::default(), &args, &mut result),
            };
            called.map(|()| result)
        };
        let second = ScriptValue::String("second".into());
        let both = ScriptValue::Tuple(vec![integer(204), second]);
        assert_same(count(Some(guard.clone())).unwrap(), both);
        assert!(count(None).is_err());

        run(&a, &vm_a, "on_keep_other").unwrap();
        let result = run(&b, &vm_b, "on_callback").unwrap();
        assert_same(result, ScriptValue::Bool(true));

        // the script is loaded again, in a new VM
        load(&a, "").unwrap();
        for _ in 0..2 {
            let error = count(Some(guard.clone())).unwrap_err();
            assert!(error.to_string().contains("isn't loaded"), "{error}");
            contexts.write().remove_resident(&a);
        }
        std::thread::spawn(move || drop(count_up)).join().unwrap();
        run(&a, &vm_a, "on_keep_other").unwrap();
    }
}
