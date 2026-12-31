//! Lua integration for bevy_mod_scripting, on `mlua-sys`.
#![cfg(any(
    feature = "lua51",
    feature = "lua52",
    feature = "lua53",
    feature = "lua54",
    feature = "luajit",
    feature = "luau"
))]

mod function;
mod globals;
mod interrupts;
mod stack;
mod user;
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

/// Adds Lua scripting to an app.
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
    use std::{
        any::TypeId,
        panic::{AssertUnwindSafe, catch_unwind},
        sync::{
            Arc,
            atomic::{AtomicI64, Ordering},
        },
    };

    use bevy_app::TaskPoolPlugin;
    use bevy_asset::{AssetPlugin, Handle};
    use bevy_ecs::reflect::AppTypeRegistry;
    use bevy_mod_scripting_bindings::{
        Arg, Callable, CurrentScriptAttachment, EnumVariantRef, Frame, FunctionCallContext,
        FunctionGroup, IntoSink, LocationContext, R, Receiver, RegisteredFunction, Rest,
        ScriptData, ScriptSchema, ScriptTypeDescriptor, ScriptValue, ScriptValueArgs, TypeIndex, V,
        builtins::builtins,
    };
    use bevy_mod_scripting_core::{
        callbacks::ScriptCallbacks, context::ScriptingLoader, error::ScriptError,
        handler::ScriptingHandler, script::Context,
    };
    use bevy_mod_scripting_world::{AccessByteSet, WorldGuard};
    use bevy_reflect::Reflect;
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
        app.register_type::<Option<i64>>().register_type::<Point>();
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

    /// A function writing what it wants, the wrappers of others only write what they should.
    struct Raw(fn(&mut dyn Sink));

    impl Callable for Raw {
        fn call(
            &self,
            _: &Frame<'_>,
            _: &dyn Args,
            sink: &mut dyn Sink,
        ) -> Result<(), InteropError> {
            (self.0)(sink);
            Ok(())
        }
    }

    fn raw(name: &'static str, function: fn(&mut dyn Sink)) -> RegisteredFunction {
        RegisteredFunction {
            callable: Arc::new(Raw(function)),
            ..RegisteredFunction::new(FunctionScope::Builtin, name, || {})
        }
    }

    /// A panic which panics again when it is dropped.
    struct Bomb;

    impl Drop for Bomb {
        fn drop(&mut self) {
            panic!("dropped");
        }
    }

    /// An error which panics when it is displayed.
    #[derive(Debug)]
    struct Unprintable;

    impl std::error::Error for Unprintable {}

    impl std::fmt::Display for Unprintable {
        fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            panic!("displayed");
        }
    }

    /// How many [`Guard`]s there are.
    static GUARDS: AtomicI64 = AtomicI64::new(0);

    /// Something Rust code has to drop.
    struct Guard;

    impl Guard {
        fn new() -> Self {
            GUARDS.fetch_add(1, Ordering::Relaxed);
            Self
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            GUARDS.fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// Calls a function of a script when it is dropped, which can be by Lua.
    struct CallsOnDrop(Arc<dyn Callable>);

    impl Drop for CallsOnDrop {
        fn drop(&mut self) {
            let (args, mut result) = (ScriptValueArgs(&[]), ScriptValue::Unit);
            let _ = self.0.call(&Frame::default(), &args, &mut result);
        }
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
            RegisteredFunction::new(builtin.clone(), "is_list", |value: ScriptValue| {
                matches!(value, ScriptValue::List(_))
            }),
            RegisteredFunction::new(builtin.clone(), "pair", || (1i64, "b".to_owned())),
            RegisteredFunction::new(builtin.clone(), "big", || "x".repeat(2 * MB)),
            RegisteredFunction::new(builtin.clone(), "panics", || -> i64 { panic!("oh no") }),
            RegisteredFunction::new(builtin.clone(), "map", |keys: Vec<ScriptValue>| {
                let entries = keys.into_iter().map(|key| (key, ScriptValue::Bool(true)));
                ScriptValue::Map(entries.collect())
            }),
            RegisteredFunction::new(builtin, "adder", adder),
            raw("many", |sink| {
                (0..100_000).for_each(|_| sink.integer(1));
            }),
            raw("huge", |sink| {
                let _ = sink.map((1 << 30) + 1, &mut |_| Ok(()));
            }),
            raw("bomb", |_| std::panic::panic_any(Bomb)),
            RegisteredFunction::new(FunctionScope::Builtin, "unprintable", || {
                Err::<(), _>(InteropError::external(Unprintable))
            }),
            raw("guarded", |sink| {
                let _guard = Guard::new();
                sink.function(Arc::new(Raw(|_| {})));
            }),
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
            -- Luau doesn't know the names of functions
            local function named(name, message) return typeof and message or name .. ": " .. message end
            assert(add(1, 2) == 3 and coroutine.wrap(function(...) return add(...) end)(1, 2) == 3)
            for _, value in ipairs({ false, 1, 1.5, "a\0b", "" }) do
                assert(echo(value) == value and (not math.type or math.type(echo(value)) == math.type(value)))
            end
            assert(echo(nil) == nil)
            local a, b, c = pair()
            assert(a == 1 and b == "b" and c == nil)

            local function check_error(expected, ...)
                local ok, message = pcall(...)
                assert(not ok and tostring(message):find(expected, 1, true), message)
            end
            check_error("argument 1: expected i64", add, 1, "x")
            check_error("expected 2 arguments, received 1", add, 1)
            check_error("a Lua thread can't be passed to Rust yet", echo, coroutine.create(function() end))
            check_error("isn't valid UTF-8", echo, "\255")
            check_error("panicked: oh no", panics)
            check_error("panicked: unknown reason", bomb) check_error("panics when it is displayed", unprintable)
            assert(next(huge()) == nil)
            -- Lua 5.1 and LuaJIT have no room for that many
            local ok, message = pcall(function() return select('#', many()) end)
            assert(ok and message == 100000 or tostring(message):find("too many values", 1, true), message)
            check_error(":27: " .. named("add", "expected 2 arguments"), function()
                add()
            end)
            local namespace = { sum = add }
            check_error(named("sum", "expected 2 arguments"), function() namespace.sum() end)
            check_error(named("sum", "argument 0: expected i64"), function() namespace:sum() end)

            local function same(a, b)
                if type(a) ~= "table" then return a == b end
                for k, v in pairs(a) do if not same(v, b[k]) then return false end end
                for k in pairs(b) do if a[k] == nil then return false end end
                return true
            end
            for _, value in ipairs({ {}, { 1, "a", { 2.5, { true } } }, { a = { b = { 1 } }, c = "d" }, { [5] = 1, [-1] = 2 } }) do
                assert(same(echo(value), value))
            end
            local long, backwards, holes = {}, {}, {}
            for i = 1, 1000 do long[i] = { i } end
            for i = 1000, 1, -1 do backwards[i] = i end
            for i = 0, 40 do holes[2 ^ i] = i end
            for _, list in ipairs({ {}, { 1, 2 }, long, backwards, { [3] = "c", [1] = "a", [2] = "b" } }) do
                assert(is_list(list) and same(echo(list), list))
            end
            for _, map in ipairs({ { 1, 2, name = "x" }, { 1, nil, 3 }, { [0] = 1, 2 }, { [2] = 1 }, holes }) do
                assert(not is_list(map) and same(echo(map), map))
            end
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
            -- types are bound, variants are passed with `:`
            local itself, two = Option.itself(2)
            assert(itself == Option and two == 2)
            itself, two = Option.Some:itself(2)
            assert(itself == Option.Some and two == 2)
            check_error('no member "doubel" on ', function() Option.doubel(2) end)
            check_error('no member "double" on ', function() Option.None.double(2) end)
            check_error(named("itself", "expected 2 arguments"), function() Option.itself() end)
            assert(getmetatable(Option) == false)
            -- Lua 5.1, 5.2 and LuaJIT don't use the names of types
            assert(not utf8 or tostring(Option):find("Option<", 1, true))
        "#;
        reload(calls, &mut vm).unwrap();

        // at the limit of nested calls, collecting garbage doesn't raise errors over Rust code
        let nested = r#"
            local function deep(n)
                if n == 0 then for i = 1, 300 do guarded() end return end
                local ok, message = pcall(deep, n - 1)
                if not ok then error(message, 0) end
            end
            for depth = 185, 200 do
                for i = 1, 30 do pcall(deep, depth) end
            end
        "#;
        load(nested).unwrap();
        assert_eq!(GUARDS.load(Ordering::Relaxed), 0);
        // nor on a stack which is almost full
        #[cfg(any(feature = "lua52", feature = "lua53"))]
        {
            let full = r#"
                local text = ("x"):rep(1000000)
                local function at(times, ...) for i = 1, times do guarded() end end
                local function try(times, len)
                    return coroutine.resume(coroutine.create(function() at(times, text:byte(1, len)) end))
                end
                local most = 999990
                while not try(1, most) do most = most - 1 end
                for _ = 1, 10 do
                    for i = 1, 2000 do guarded() end
                    assert(try(8000, most))
                end
            "#;
            let result = load(full);
            assert_eq!(GUARDS.load(Ordering::Relaxed), 0);
            result.unwrap();
        }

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
            echo(on_sum) -- Rust drops it, the next call removes it from the registry
            function on_random() return math.random() end
            function on_rethrow()
                local _, err = pcall(function() add(1) end)
                assert("failed: " .. err == "failed: " .. tostring(err) and echo(err) == tostring(err))
                coroutine.wrap(function() error(err) end)()
            end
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
            ("on_sum", vec![list], "argument 1: expected i64"),
        ] {
            let error = call(name, args, &mut vm).unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
            assert_eq!(vm.stack_len(), 0);
        }

        // errors of functions come back as they were, whatever scripts did with them, and say where the function was called
        let error = call("on_rethrow", vec![], &mut vm).unwrap_err();
        let source = std::error::Error::source(&error).unwrap();
        assert!(
            matches!(
                source.downcast_ref(),
                Some(InteropError::Function(error)) if matches!(
                    error.error,
                    InteropError::ArgumentCount { expected: 2, received: 1 }
                )
            ),
            "{error:?}"
        );
        let line = callbacks.lines().position(|line| line.contains("add(1)"));
        let location = LocationContext {
            script_name: Some(attachment.to_string()),
            line: line.unwrap() as u32 + 1,
            col: None,
        };
        assert_eq!(error.location(), Some(&location));
        assert_eq!(ScriptError::from(error).location(), Some(&location));

        // the same in every VM
        let random = || {
            let mut vm = load(callbacks).unwrap();
            call("on_random", vec![], &mut vm).unwrap()
        };
        assert_same(random(), random());

        // functions can go over the limit, the script fails at its next allocation
        let mut vm = load("").unwrap();
        vm.set_memory_limit(Some(MB));
        reload("assert(#big() == 2 * 1024 * 1024)", &mut vm).unwrap();
        let error = reload("local text = big() .. 'x'", &mut vm).unwrap_err();
        assert!(error.to_string().contains("not enough memory"), "{error}");
    }

    #[derive(Reflect, Clone, PartialEq)]
    struct Point {
        x: f32,
        tags: Vec<String>,
    }

    /// Counts to `x`, once
    fn count_to(
        ctxt: FunctionCallContext,
        point: R<Point>,
    ) -> Result<Arc<dyn Callable>, InteropError> {
        let (last, count) = (point.x as i64, AtomicI64::new(0));
        let next = move || Some(count.fetch_add(1, Ordering::Relaxed) + 1).filter(|n| *n <= last);
        let next = next.into_callable();
        next.resolve(ctxt.schema()?)?;
        Ok(next)
    }

    #[test]
    fn references_reach_values_in_the_world() {
        let point = |x| {
            V(Point {
                x,
                tags: vec!["a".into()],
            })
        };
        let on_point = |name, function: Arc<dyn Callable>| RegisteredFunction {
            callable: function,
            ..RegisteredFunction::new(FunctionScope::OnType(TypeId::of::<Point>()), name, || {})
        };
        let mut app = app([
            RegisteredFunction::new(FunctionScope::Builtin, "point", point),
            RegisteredFunction::new(
                FunctionScope::Builtin,
                "point_of",
                move |_: Rest<ScriptValue>| point(0.0),
            ),
            RegisteredFunction::new(FunctionScope::Builtin, "echo", |value: ScriptValue| value),
            RegisteredFunction::new(
                FunctionScope::Group(TypeId::of::<OnVariants>()),
                "eq",
                |_: EnumVariantRef, other: ScriptValue| matches!(other, ScriptValue::Reference(_)),
            ),
            on_point("double", (|a: R<Point>| a.x * 2.0).into_callable()),
            on_point(
                "add",
                (move |a: R<Point>, b: R<Point>| point(a.x + b.x)).into_callable(),
            ),
            on_point(
                "mul",
                (move |a: R<Point>, b: f32| point(a.x * b)).into_callable(),
            ),
            on_point(
                "rsub",
                (move |a: R<Point>, b: f32| point(b - a.x)).into_callable(),
            ),
            on_point("neg", (move |a: R<Point>| point(-a.x)).into_callable()),
            on_point("len", (|_: R<Point>| 7i64).into_callable()),
            on_point("eq", (|a: R<Point>, b: R<Point>| *a == *b).into_callable()),
            on_point("lt", (|a: R<Point>, b: R<Point>| a.x < b.x).into_callable()),
            on_point(
                "display",
                (|a: R<Point>| format!("at {}", a.x)).into_callable(),
            ),
            on_point("iter", count_to.into_callable()),
        ]);

        let attachment = ScriptAttachment::StaticScript(Handle::default());
        let cache = WorldGuard::setup_cache(app.world(), CurrentScriptAttachment(None));
        let guard = WorldGuard::new_exclusive(app.world_mut(), cache);
        let source = r#"
            local function check_error(expected, ...)
                local ok, message = pcall(...)
                assert(not ok and tostring(message):find(expected, 1, true), message)
            end
            -- the first reference makes the metatable of its type, which needs more room than many arguments leave
            local many, first = {}, nil
            for i = 1, 7999 do many[i] = i end
            for count = 7999, 7900, -1 do
                local ok, result = pcall(function() return point_of((unpack or table.unpack)(many, 1, count)) end)
                if ok then first = result break end
                assert(tostring(result):find("too many", 1, true), result)
            end
            assert(first.x == 0)
            local a, b = point(1), point(2)

            -- fields are read and written in place, also through other references
            a.x = a.x + 2
            assert(a.x == 3 and echo(a).x == 3 and echo({ a })[1].x == 3)
            a.x = 1
            assert(a.tags[1] == "a")
            a.tags[1] = "b"
            assert(a.tags[1] == "b" and b.tags[1] == "a")
            check_error("no member", function() return a.y end)
            check_error("no member", function() a.y = 1 end)
            check_error("invalid", function() return a.tags[5] end)
            check_error("expected f32", function() a.x = "text" end)
            check_error("a method can't be assigned to", function() a.double = 1 end)

            assert(a:double() == 2 and a.double == b.double)
            assert((a + b).x == 3 and (a * 5).x == 5 and (5 * a).x == 5 and (5 - a).x == 4 and (-a).x == -1)
            check_error("isn't supported between", function() return a - b end)
            check_error("Point has no `div`", function() return a / 2 end)
            check_error("Point has no `rdiv`", function() return 2 / a end)
            check_error("isn't supported between", function() return import_namespace("core")["Option<i64>"] + a end)
            check_error("argument 1", function() return a + 1 end)
            assert(a ~= b and a == a and point(5) == point(5) and a ~= 1)
            assert(a < b and a <= b and b > a and b >= a and not (b <= a) and a <= a)
            assert(#a == 7 and tostring(a) == "at 1")
            local count = 0
            for n in pairs(point(3)) do count = count + n end
            assert(count == 6)
            local _, message = pcall(function() for _ in pairs(1) do end end)
            assert(tostring(message):find("}%):%d+: ") and tostring(message):find("table expected"), message)

            local Option = import_namespace("core")["Option<i64>"]
            assert(Option.None == a and Option.None ~= Option.Some and Option ~= Option.None)
            assert(getmetatable(a) == false)
            for i = 1, 10000 do assert(point(i).tags[1] == "a") end

            -- weak tables still have keys Lua dropped, those aren't references anymore
            local weak, seen = setmetatable({}, { __mode = "k" }), 0
            for i = 1, 5000 do
                weak[point(i)] = i
                for p, x in pairs(i % 20 == 0 and weak or {}) do
                    seen = seen + 1
                    local ok, got = pcall(function() return echo(p).x end)
                    assert(not ok or got == x)
                end
            end
            assert(seen > 5000)
        "#;
        let source = if cfg!(feature = "luau") {
            format!("{source} for n in point(1) do assert(n == 1) end")
        } else {
            source.to_owned()
        };
        let mut vm =
            LuaScriptingPlugin::load(&attachment, source.as_bytes(), guard.clone()).unwrap();
        // garbage of only references doesn't pile up. Lua 5.3 has no collector which can keep up
        let garbage = b"for i = 1, 500000 do point_of() end";
        let other = LuaScriptingPlugin::load(&attachment, garbage, guard.clone()).unwrap();
        let used = other.used_memory();
        assert!(used < MB || cfg!(feature = "lua53"), "{used}");

        // the first reference to a type can be an argument, before the VM is entered
        let world = guard.clone();
        WorldGuard::with_existing_static_guard(guard, |static_guard| {
            let reference = {
                let schema = world.script_schema().unwrap();
                let frame = schema.frame(static_guard.clone(), Language::Lua).unwrap();
                let mut result = ScriptValue::Unit;
                let id = (schema.functions.in_scope(&FunctionScope::Builtin))
                    .find_map(|(name, id)| (name == "point").then_some(id));
                let point = &schema.functions.get(id.unwrap()).unwrap().callable;
                let args = [ScriptValue::Float(4.5)];
                point
                    .call(&frame, &ScriptValueArgs(&args), &mut result)
                    .unwrap();
                result
            };
            let source =
                b"function on_point(p) return p.tags, p.x end function on_x(p) return p.x end";
            let mut other =
                LuaScriptingPlugin::load(&attachment, source, static_guard.clone()).unwrap();
            for vm in [&mut vm, &mut other] {
                reload(&attachment, source, vm, static_guard.id()).unwrap();
                let args = [reference.clone()];
                for (name, expected) in [("on_point", "Reference"), ("on_x", "Float(4.5)")] {
                    let mut result = ScriptValue::Unit;
                    let args = ScriptValueArgs(&args);
                    vm.call(&attachment, name, &args, &mut result).unwrap();
                    assert!(format!("{result:?}").contains(expected), "{result:?}");
                }
                assert_eq!(vm.stack_len(), 0);
            }
        });
    }

    /// A table with these fields.
    #[derive(ScriptData)]
    #[script_data(bms_bindings_path = "bevy_mod_scripting_bindings")]
    struct Options {
        name: String,
        sizes: Vec<i64>,
    }

    /// An argument which panics when it is passed to Lua.
    struct Panics;

    impl IntoSink for Panics {
        bevy_mod_scripting_bindings::nothing_to_resolve!();

        unsafe fn into_sink(
            self,
            _: (),
            _: &mut dyn Sink,
            _: &Frame<'_>,
        ) -> Result<(), InteropError> {
            panic!("converted");
        }

        fn script_type() -> ScriptTypeDescriptor {
            ScriptTypeDescriptor::Any
        }
    }

    #[test]
    fn scripts_cannot_reach_unsandboxed_code() {
        let mut vm = LuaVM::new(&LuaGlobals::default(), &Default::default()).unwrap();
        // what a script can do before it is reloaded: replace functions, and have its own called by setting globals
        let attack = br#"
            local own_load = load or function() return function() return _G end end
            replaced = function() error("replaced") end
            string.format, string.rep, table.concat, math.floor = replaced, replaced, replaced, replaced
            local strings = getmetatable("")
            strings.__index = function() return replaced end
            strings.__len, strings.__concat = replaced, replaced
            stolen = {}
            setmetatable(_G, { __newindex = function(globals, name, value)
                local strings = getmetatable("")
                rawset(globals, name, value)
                stolen[#stolen + 1] = own_load("return _G")()
                stolen[#stolen + 1] = coroutine.wrap(function() return own_load("return _G")() end)()
                stolen[#stolen + 1] = type(strings) == "table" and strings.__index or nil
            end })
        "#;
        vm.exec("attack.lua", attack).unwrap();
        let setup = br#"
            local env = ...
            assert(string.format("%d", 1) == "1" and ("%d"):format(1) == "1" and ("x"):rep(2) == "xx")
            assert(table.concat({ 1, 2 }) == "12" and math.floor(1.5) == 1)
            env.given = 1
            for _, library in ipairs({ "string", "table", "math", "coroutine", "os" }) do
                assert(_G[library] ~= env[library], library)
            end
            env.table.added = true
            assert(not table.added)
        "#;
        let mut app = app([]);
        let cache = WorldGuard::setup_cache(app.world(), CurrentScriptAttachment(None));
        let guard = WorldGuard::new_exclusive(app.world_mut(), cache);
        // SAFETY: scripts only get a number
        WorldGuard::with_existing_static_guard(guard, |_| unsafe {
            vm.exec_unsandboxed::<()>("setup.lua", setup, ()).unwrap();
        });
        let check = br#"
            assert(given == 1 and table.added and #stolen >= 2)
            for _, value in ipairs(stolen) do
                assert(value == _G or value == getmetatable("").__index, "stole something")
                assert(type(value) ~= "table" or not rawget(value, "debug"), "stole the globals")
            end
            assert(not pcall(string.format, "") and not pcall(function() return ("x"):rep(2) end))
        "#;
        vm.exec("check.lua", check).unwrap();
    }

    #[test]
    fn users_set_up_contexts() {
        let mut app = app([]);
        let attachment = ScriptAttachment::StaticScript(Handle::default());
        let cache = WorldGuard::setup_cache(app.world(), CurrentScriptAttachment(None));
        let guard = WorldGuard::new_exclusive(app.world_mut(), cache);
        let mut vm = LuaScriptingPlugin::load(&attachment, b"", guard.clone()).unwrap();
        let fails = |result: Result<(), InteropError>, expected: &str| {
            let error = result.unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        };

        WorldGuard::with_existing_static_guard(guard, |_| {
            // values are those functions return, or take
            vm.set_global("number", 5).unwrap();
            vm.set_global("text", "a\0b").unwrap();
            vm.set_global("list", vec![1.5, 2.5]).unwrap();
            vm.set_global("pair", (1, "b".to_owned())).unwrap();
            let point = Point {
                x: 2.0,
                tags: vec![],
            };
            vm.set_global("point", V(point)).unwrap();
            let check = br#"
                assert(number == 5 and text == "a\0b" and #list == 2 and list[2] == 2.5)
                assert(pair[1] == 1 and pair[2] == "b" and point.x == 2)
                point.x = 3
            "#;
            vm.exec("check.lua", check).unwrap();
            assert_eq!(vm.global::<i64>("number").unwrap(), 5);
            assert_eq!(vm.global::<Vec<f32>>("list").unwrap(), [1.5, 2.5]);
            assert_eq!(vm.global::<V<Point>>("point").unwrap().x, 3.0);
            vm.set_global("number", ()).unwrap();
            assert_eq!(vm.global::<Option<i64>>("number").unwrap(), None);
            let wrong = vm.global::<i64>("text").map(|_| ());
            fails(wrong, "the global `text`: expected i64");

            // functions
            vm.set_function("add", |a: i64, b: i64| a + b).unwrap();
            vm.set_function("moved", |point: R<Point>, x: f32| {
                V(Point {
                    x: point.x + x,
                    tags: vec![],
                })
            })
            .unwrap();
            assert_eq!(vm.call_global::<i64>("add", (1, 2)).unwrap(), 3);
            let source = b"function count(...) return select('#', ...), 'second' end";
            vm.exec("count.lua", source).unwrap();
            assert_eq!(vm.call_global::<i64>("count", ()).unwrap(), 0);
            assert_eq!(vm.call_global::<i64>("count", 1).unwrap(), 1);
            assert_eq!(vm.call_global::<i64>("count", (1, 2, 3)).unwrap(), 3);
            fails(
                vm.call_global("missing", ()),
                "no global function `missing`",
            );
            fails(vm.call_global("add", 1), "expected 2 arguments, received 1");

            // expressions, or code which returns something
            assert_eq!(vm.eval::<i64>("a.lua", b"add(1, 2) * 2").unwrap(), 6);
            let code = b"local x = moved(point, 1).x\nreturn x, 'second'";
            assert_eq!(vm.eval::<f32>("a.lua", code).unwrap(), 4.0);
            assert_same(vm.eval("a.lua", b"local x = 1").unwrap(), ScriptValue::Unit);
            fails(vm.eval("a.lua", b"\nx = = 1"), "a.lua:2: ");
            fails(vm.eval("a.lua", b"error('oops')"), "stack traceback");

            // trusted code has all of Lua's globals, also the code it loads. Scripts only get what it gives them
            let setup = br#"
                local env = ...
                assert(debug and _G ~= env and not env.debug and env.add(1, 2) == 3)
                -- the `load` of 5.1 only takes functions
                local load = loadstring or load
                assert(not load or load("return debug")() == debug)
                own, env.given = true, type(debug.traceback)
                env.uses_debug = function() return debug ~= nil end
            "#;
            let double = br#"
                local env, options, more = ...
                assert(more == nil or more == "more")
                return { name = options.name .. "!", sizes = { options.sizes[1] * 2 } }
            "#;
            let options = |name: &str| Options {
                name: name.into(),
                sizes: vec![2],
            };
            // SAFETY: scripts only get harmless values
            unsafe {
                vm.exec_unsandboxed::<()>("setup.lua", setup, ()).unwrap();
                vm.exec_unsandboxed::<()>("a.lua", b"assert(own)", ())
                    .unwrap();
                let oops = vm.exec_unsandboxed("a.lua", b"error('oops')", 1);
                fails(oops, "a.lua:1: oops");
                fails(vm.exec_unsandboxed("a.lua", b"x = = 1", 1), "a.lua:1: ");

                // tables both ways, alone or as one of several arguments
                let doubled: Options = vm.exec_unsandboxed("a.lua", double, options("a")).unwrap();
                assert_eq!((&*doubled.name, &*doubled.sizes), ("a!", &[4][..]));
                let args = (options("b"), "more");
                let doubled: Options = vm.exec_unsandboxed("a.lua", double, args).unwrap();
                assert_eq!(doubled.name, "b!");
                let wrong = vm.exec_unsandboxed::<Options>("a.lua", b"return { name = 1 }", ());
                fails(wrong.map(|_| ()), "name");

                // more than Lua has room for by default, and none without the environment
                let args = ScriptValue::Tuple(vec![ScriptValue::Integer(1); 100]);
                let count = b"return select('#', ...)";
                assert_eq!(
                    vm.exec_unsandboxed::<i64>("a.lua", count, args).unwrap(),
                    101
                );
                assert_eq!(vm.exec_unsandboxed::<i64>("a.lua", count, ()).unwrap(), 1);

                // converting arguments can panic, scripts stay sandboxed
                let panics = AssertUnwindSafe(|| vm.exec_unsandboxed::<()>("a.lua", b"", Panics));
                assert!(catch_unwind(panics).is_err());
            }
            let check = br#"
                assert(not debug and not own and given == "function" and uses_debug())
                assert(not load or load("return debug")() == nil)
                assert(coroutine.wrap(function() return debug end)() == nil)
            "#;
            vm.exec("check.lua", check).unwrap();

            // whatever scripts did to the global table
            let source = b"setmetatable(_G, { __index = error, __newindex = error })";
            vm.exec("a.lua", source).unwrap();
            vm.set_global("new", true).unwrap();
            assert!(vm.global::<bool>("new").unwrap());
            assert!(vm.global::<Option<bool>>("newer").unwrap().is_none());

            // Rust values are dropped once nothing uses them, scripts' functions once Rust doesn't
            let value = Arc::new(());
            let held = value.clone();
            let hold = move || Arc::strong_count(&held) as i64;
            vm.set_function("hold", hold).unwrap();
            assert_eq!(vm.call_global::<i64>("hold", ()).unwrap(), 2);
            let kept: Arc<dyn Callable> = vm
                .eval(
                    "a.lua",
                    b"(function(f) return function() return f end end)(hold)",
                )
                .unwrap();
            vm.set_global("hold", ()).unwrap();
            vm.collect_garbage();
            assert_eq!(Arc::strong_count(&value), 2);
            drop(kept);
            vm.collect_garbage();
            assert_eq!(Arc::strong_count(&value), 1);

            #[cfg(feature = "luau")]
            {
                vm.exec("a.lua", b"table.freeze(setmetatable(_G, nil))")
                    .unwrap();
                fails(vm.set_global("x", 1), "read-only");
                fails(vm.set_function("x", || 1), "read-only");
            }
            assert_eq!(vm.stack_len(), 0);
        });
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
            RegisteredFunction::new(
                builtin.clone(),
                "counts_from_one",
                |ctxt: FunctionCallContext| ctxt.frame().one_indexed(),
            ),
            RegisteredFunction::new(
                builtin.clone(),
                "call_without_world",
                |function: Function| {
                    let frame = Frame::default().with_language(Language::Rune);
                    function.call(&frame, &ScriptValueArgs(&[]), &mut ScriptValue::Unit)
                },
            ),
            RegisteredFunction::new(builtin.clone(), "reader", || {
                Arc::new(CallsWhileReading) as Arc<dyn Callable>
            }),
            RegisteredFunction::new(builtin, "hold", |function: Function| {
                let held = CallsOnDrop(function);
                let function = move || {
                    let _ = &held;
                };
                function.into_callable()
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
            assert(not ok and tostring(message):find("oops", 1, true), message)
            local function recurse() return call(recurse) end
            ok, message = pcall(recurse)
            assert(not ok and tostring(message):find("stack overflow", 1, true), tostring(message):sub(-200))
            assert(call(function(...) return select('#', ...) end, 1, nil, 3) == 3)

            -- with the world of the caller, but counting like Lua
            local counted
            ok, message = pcall(call_without_world, function() counted = counts_from_one() script() end)
            assert(counted and not ok and tostring(message):find("world", 1, true), message)
            assert(script() == me)

            local read, t = 0, { a = 1, b = 2, c = 3 }
            reader()(t, function() read = read + 1 end)
            assert(read == 3)
            ok, message = pcall(reader(), t, function()
                for key in pairs(t) do t[key] = nil end
                for i = 1, 100 do t[i] = i end
            end)
            assert(not ok and tostring(message):find("a table was changed", 1, true), message)

            register_callback("on_count", function() return count_up(100) end)
            function on_count() error("replaced") end
            assert(not pcall(register_callback, "on_count"))
            export_namespace("script.a", "count", "on_count")
            function on_fail() call(function() error("inner") end) end
            export_namespace("script.a", "fail", "on_fail")
            function on_keep_other() keep(function(f, ...) return f(...) end) end

            -- not while Lua drops a value
            local dropped = 0
            for _ = 1, 10000 do hold(function() dropped = dropped + 1 end) end
            assert(dropped == 0)

            -- calls b, which calls this again
            local deepest, hop = 0, nil
            local function hop_back(n)
                deepest = math.max(deepest, n)
                return call(hop, n + 1)
            end
            function on_keep_hop() keep(hop_back) end
            function on_hop()
                hop = kept()
                local ok, message = pcall(hop_back, 1)
                assert(not ok and tostring(message):find("stack overflow", 1, true), tostring(message):sub(-200))
                return deepest
            end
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
            function on_fail()
                local fail = import_namespace("script.a").fail
                local ok, message = pcall(fail)
                assert(not ok and tostring(message):find("inner") and not tostring(message):find("traceback"), message)
                fail()
            end
            -- waits for a, which calls back into this script, the table is copied into both
            function on_callback()
                return kept()(function(t)
                    return script() == me and #t == 2 and t[2] == 2 and t.name == "x"
                end, { 1, 2, name = "x" })
            end
            function on_keep_hop()
                local hop = kept()
                keep(function(n) return call(hop, n + 1) end)
            end
        "#;
        let vm_b = load(&b, source_b).unwrap();

        let integer = ScriptValue::Integer;
        // through core, as a isn't entered
        assert_same(run(&b, &vm_b, "on_through_core").unwrap(), integer(3));
        assert_same(run(&a, &vm_a, "on_count").unwrap(), integer(103));
        assert_same(run(&b, &vm_b, "on_import").unwrap(), integer(203));
        // one traceback, of the innermost function
        for (script, vm) in [(&a, &vm_a), (&b, &vm_b)] {
            let error = run(script, vm, "on_fail").unwrap_err().to_string();
            assert!(error.contains("inner"), "{error}");
            assert_eq!(error.matches("stack traceback").count(), 1, "{error}");
        }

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

        // both together can't nest deeper than one alone
        run(&a, &vm_a, "on_keep_hop").unwrap();
        run(&b, &vm_b, "on_keep_hop").unwrap();
        let deepest = run(&a, &vm_a, "on_hop").unwrap();
        assert!(
            matches!(deepest, ScriptValue::Integer(50..=200)),
            "{deepest:?}"
        );

        // Lua fails to handle an error while there is no memory left. That error doesn't jump over the Rust code of `call`, which would
        // leave the state of the coroutine behind
        #[cfg(any(feature = "lua51", feature = "lua52", feature = "lua53"))]
        for free_strings in 0..100 {
            let source = r#"
                local kept, len, first, last = {}, 0, 0, 0
                for i = 1, 8000 do kept[i] = false end
                local function fill(size)
                    while true do kept[len + 1] = ("x"):rep(size) .. len len = len + 1 end
                end
                local function fill_rest()
                    while true do kept[len + 1] = len .. "" len = len + 1 end
                end
                local deep, inner
                deep = setmetatable({}, { __index = function(_, n)
                    if n > 0 then return deep[n - 1] end
                    return call(inner)
                end })
                function inner()
                    for i = first + 1, last - FREE_STRINGS do kept[i] = (i - 1) .. "" end
                    return deep[50]
                end
                local endless
                endless = setmetatable({}, { __index = function(_, n) return endless[n + 1] end })
                local function handler()
                    pcall(fill, 50000) pcall(fill, 5000)
                    first = len
                    pcall(fill_rest)
                    last = len
                    for i = first + 1, last do kept[i] = false end
                    return deep[12]
                end
                coroutine.wrap(function() xpcall(function() return endless[1] end, handler) end)()
            "#;
            let source = source.replace("FREE_STRINGS", &free_strings.to_string());
            let mut vm = LuaScriptingPlugin::load(&a, b"", guard.clone()).unwrap();
            let main = vm.enter(None, |data, _| data.state()).unwrap();
            vm.set_memory_limit(Some(vm.used_memory() + MB));
            let _ = LuaScriptingPlugin::reload(&a, source.as_bytes(), &mut vm, guard.clone());
            assert_eq!(vm.enter(None, |data, _| data.state()).unwrap(), main);
        }

        // the script is loaded again, in a new VM
        load(&a, "").unwrap();
        for _ in 0..2 {
            let error = count(Some(guard.clone())).unwrap_err();
            assert!(error.to_string().contains("isn't loaded"), "{error}");
            contexts.write().remove_resident(&a);
        }
        std::thread::spawn(move || drop(count_up)).join().unwrap();
        run(&a, &vm_a, "on_keep_other").unwrap();

        // in a system running in parallel with others, which could be running the script
        let function = kept.lock().take().unwrap();
        drop(guard);
        let registry = app.world().resource::<AppTypeRegistry>().0.clone();
        let cache = WorldGuard::setup_cache(app.world(), CurrentScriptAttachment(None));
        let world = app.world().as_unsafe_world_cell_readonly();
        let allowed = AccessByteSet::from_allowed_list(&[]);
        // SAFETY: it can't access anything
        let guard = unsafe { WorldGuard::new_non_exclusive(world, allowed, None, registry, cache) };
        let schema = guard.script_schema().unwrap();
        let frame = schema.frame(guard.clone(), Language::Lua).unwrap();
        let error = function
            .call(&frame, &ScriptValueArgs(&[]), &mut ScriptValue::Unit)
            .unwrap_err();
        assert!(error.to_string().contains("in parallel"), "{error}");
    }
}
