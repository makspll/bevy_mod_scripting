//! The API of [`LuaVM`] for users, i.e. to set up the contexts of scripts in initializers.

use std::ffi::CString;
use std::time::Duration;

use bevy_mod_scripting_bindings::{
    Frame, FromArg, InteropError, IntoCallable, IntoSink, WorldExtensions,
};
use bevy_mod_scripting_world::ThreadWorldContainer;
use mlua_sys::*;

use crate::{
    LuaVM,
    stack::{
        call::{
            lua_call_script, lua_eval_source, lua_pop_error, lua_run_source, lua_run_unsandboxed,
        },
        globals::{lua_push_script_global, lua_set_script_global},
        interrupts::lua_set_interrupted,
        value::{lua_push_args, lua_push_one, lua_read_result},
    },
    vm::attach_traceback,
};

/// Setting up the contexts of scripts, i.e. in an initializer:
///
/// ```
/// # use bevy_mod_scripting_core::ConfigureScriptPlugin;
/// # use bevy_mod_scripting_lua::LuaScriptingPlugin;
/// LuaScriptingPlugin::default().add_context_initializer(|_, vm| {
///     vm.set_global("MAX_ENEMIES", 10)?;
///     vm.set_function("double", |x: f64| x * 2.0)?;
///     vm.exec("setup.lua", b"function is_full(count) return count >= MAX_ENEMIES end")?;
///     assert!(vm.call_global::<bool>("is_full", 12)?);
///     Ok(())
/// });
/// ```
///
/// Values are converted like those of functions: scripts can be given what a function can return ([`IntoSink`]), and what a function
/// can take can be read from them ([`FromArg`]). This needs the world, which initializers have.
///
/// | Lua | Rust |
/// |-----|------|
/// | nil, boolean, number, string | `()` or `Option`, `bool`, `i64`, `f32`, .., `String` |
/// | table | `Vec`, `HashMap`, a struct with `#[derive(ScriptData)]` |
/// | function | `Arc<dyn Callable>` |
/// | reference | `V<T>` for a copy of the value, or a `ReflectReference` |
/// | anything | [`ScriptValue`](bevy_mod_scripting_bindings::ScriptValue) |
impl LuaVM {
    /// Runs Lua source code, `name` is what errors call it. Bytecode is rejected, as it can break memory safety.
    ///
    /// ```
    /// # use bevy_mod_scripting_bindings::InteropError;
    /// # use bevy_mod_scripting_lua::LuaVM;
    /// # fn setup(vm: &mut LuaVM) -> Result<(), InteropError> {
    /// vm.exec("math.lua", b"function math.clamp(x, low, high) return math.max(low, math.min(x, high)) end")?;
    ///
    /// let error = vm.exec("broken.lua", b"local x = nil\nx.y = 1").unwrap_err();
    /// assert!(error.to_string().contains("broken.lua:2: "));
    /// # Ok(())
    /// # }
    /// ```
    pub fn exec(&mut self, name: &str, source: &[u8]) -> Result<(), InteropError> {
        let name = file_name(name)?;
        self.run_as_current(|state, _| {
            // SAFETY: the state is open, and only this method uses its stack
            match unsafe { lua_run_source(state, &name, source) } {
                LUA_OK => Ok(()),
                // SAFETY: `lua_run_source` pushed an error
                _ => Err(unsafe { lua_pop_error(state) }),
            }
        })
    }

    /// Runs Lua source code like [`LuaVM::exec`], and returns its first result: that of an expression, or what the code returns.
    ///
    /// ```
    /// # use bevy_mod_scripting_bindings::InteropError;
    /// # use bevy_mod_scripting_lua::LuaVM;
    /// # fn setup(vm: &mut LuaVM) -> Result<(), InteropError> {
    /// assert_eq!(vm.eval::<i64>("sum.lua", b"1 + 2")?, 3);
    ///
    /// let squares: Vec<i64> = vm.eval("squares.lua", br#"
    ///     local squares = {}
    ///     for i = 1, 4 do squares[i] = i * i end
    ///     return squares
    /// "#)?;
    /// assert_eq!(squares, [1, 4, 9, 16]);
    /// # Ok(())
    /// # }
    /// ```
    pub fn eval<T: FromArg>(&mut self, name: &str, source: &[u8]) -> Result<T, InteropError> {
        let name = file_name(name)?;
        self.run_as_current(|state, frame| {
            // SAFETY: the state is open, and only this method uses its stack
            unsafe {
                let status = lua_eval_source(state, &name, source); // result or error
                lua_read_result(state, status, frame) //
            }
        })
    }

    /// Runs trusted Lua source code with all of Lua's own globals (`io`, `debug`, `require`, ..), whatever
    /// [`LuaGlobals`](crate::LuaGlobals) allows scripts.
    ///
    /// The code gets the global table of scripts as its first argument, to change what they have, and then `args`, like
    /// [`LuaVM::call_global`]. What it returns is the result:
    ///
    /// ```
    /// # use bevy_mod_scripting_bindings::{InteropError, ScriptData};
    /// # use bevy_mod_scripting_lua::LuaVM;
    /// #[derive(ScriptData)]
    /// # #[script_data(bms_bindings_path = "bevy_mod_scripting_bindings")]
    /// struct Paths {
    ///     home: Option<String>,
    ///     separator: String,
    /// }
    ///
    /// # fn setup(vm: &mut LuaVM) -> Result<(), InteropError> {
    /// let code = br#"
    ///     local env, options = ...
    ///     -- scripts get `getenv`, but only for some variables
    ///     local allowed = {}
    ///     for _, name in ipairs(options.allowed) do allowed[name] = true end
    ///     function env.getenv(name) return allowed[name] and os.getenv(name) end
    ///
    ///     return { home = os.getenv("HOME"), separator = package.config:sub(1, 1) }
    /// "#;
    /// let options = std::collections::HashMap::from([("allowed", vec!["LANG", "USER"])]);
    /// // SAFETY: scripts get nothing they could break memory safety with
    /// let paths: Paths = unsafe { vm.exec_unsandboxed("setup.lua", code, options) }?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// Without arguments and results, that is `vm.exec_unsandboxed::<()>("setup.lua", code, ())`.
    ///
    /// Globals the code sets for itself are kept for the next time, scripts don't see them.
    ///
    /// # Safety
    /// Neither the code nor what it gives to scripts breaks memory safety, see [`LuaGlobals::allow`](crate::LuaGlobals::allow). It sets no
    /// `__gc`, as Lua calls those in the middle of Rust functions.
    ///
    /// Scripts can't replace anything this code calls by itself: it has its own globals, libraries and string methods. But it can be handed
    /// their functions, in the global table of scripts. Functions it gives to scripts run later, when strings have the methods of scripts:
    /// use `string.format(s)` rather than `s:format()` there.
    pub unsafe fn exec_unsandboxed<T: FromArg>(
        &mut self,
        name: &str,
        source: &[u8],
        args: impl IntoSink,
    ) -> Result<T, InteropError> {
        let name = file_name(name)?;
        self.run_as_current(|state, frame| {
            // SAFETY: the state is open, and only this method uses its stack. The rest is promised by the caller
            unsafe {
                let args = lua_push_args(state, frame, args)?; // args..
                let status = lua_run_unsandboxed(state, &name, source, args)?; // result or error
                lua_read_result(state, status, frame) //
            }
        })
    }

    /// The global `name` of scripts, `Option<T>` if it can be missing. Ignores metatables of the global table.
    ///
    /// ```
    /// # use bevy_mod_scripting_bindings::InteropError;
    /// # use bevy_mod_scripting_lua::LuaVM;
    /// # use std::collections::HashMap;
    /// # fn setup(vm: &mut LuaVM) -> Result<(), InteropError> {
    /// vm.exec("settings.lua", b"settings = { volume = 0.5, speed = 2 }")?;
    /// let settings: HashMap<String, f64> = vm.global("settings")?;
    /// assert_eq!(settings["volume"], 0.5);
    ///
    /// assert_eq!(vm.global::<Option<bool>>("missing")?, None);
    /// # Ok(())
    /// # }
    /// ```
    pub fn global<T: FromArg>(&mut self, name: &str) -> Result<T, InteropError> {
        self.run_as_current(|state, frame| {
            // SAFETY: the state is open, and only this method uses its stack
            unsafe {
                lua_push_script_global(state, name); // value
                lua_read_result(state, LUA_OK, frame) //
            }
        })
        .map_err(|error| error.with_context(format!("the global `{name}`")))
    }

    /// Gives scripts `value` as the global `name`, or takes it away for `()`. Ignores metatables of the global table.
    ///
    /// ```
    /// # use bevy_mod_scripting_bindings::InteropError;
    /// # use bevy_mod_scripting_lua::LuaVM;
    /// # use std::collections::HashMap;
    /// # fn setup(vm: &mut LuaVM) -> Result<(), InteropError> {
    /// vm.set_global("LEVELS", vec!["cave", "forest"])?;
    /// vm.set_global("SETTINGS", HashMap::from([("volume", 0.5), ("speed", 2.0)]))?;
    /// vm.exec("a.lua", b"assert(LEVELS[1] == 'cave' and SETTINGS.speed == 2)")?;
    ///
    /// vm.set_global("LEVELS", ())?;
    /// vm.exec("a.lua", b"assert(LEVELS == nil)")?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_global(&mut self, name: &str, value: impl IntoSink) -> Result<(), InteropError> {
        self.run_as_current(|state, frame| {
            // SAFETY: the state is open, and only this method uses its stack
            unsafe {
                lua_push_one(state, |sink| value.write(sink, frame))?; // value
                lua_set_script_global(state, name) //
            }
        })
    }

    /// Gives scripts a Rust function as the global `name`. It can take and return what registered functions can:
    ///
    /// ```
    /// # use bevy_ecs::entity::Entity;
    /// # use bevy_mod_scripting_bindings::{FunctionCallContext, InteropError, V, WorldExtensions};
    /// # use bevy_mod_scripting_lua::LuaVM;
    /// # fn setup(vm: &mut LuaVM) -> Result<(), InteropError> {
    /// vm.set_function("greet", |name: String| format!("hello {name}"))?;
    /// vm.exec("a.lua", b"assert(greet('bevy') == 'hello bevy')")?;
    ///
    /// fn spawn_many(ctxt: FunctionCallContext, count: usize) -> Result<Vec<V<Entity>>, InteropError> {
    ///     let world = ctxt.world()?;
    ///     (0..count).map(|_| world.spawn().map(V)).collect()
    /// }
    /// vm.set_function("spawn_many", spawn_many)?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// Only this VM has it. [Registered](bevy_mod_scripting_bindings::RegisteredFunction) functions are in every language, and in the
    /// generated documentation.
    pub fn set_function<Marker>(
        &mut self,
        name: &str,
        function: impl IntoCallable<Marker>,
    ) -> Result<(), InteropError> {
        let function = function.into_callable();
        let world = ThreadWorldContainer::try_get_context()?.world;
        function.resolve(&world.script_schema()?.schema)?;
        self.set_global_function(name, function)
    }

    /// Calls the global function `name` of scripts, and returns its first result. A tuple is several arguments, `()` is none.
    ///
    /// ```
    /// # use bevy_mod_scripting_bindings::{InteropError, ScriptValue};
    /// # use bevy_mod_scripting_lua::LuaVM;
    /// # fn setup(vm: &mut LuaVM) -> Result<(), InteropError> {
    /// vm.exec("a.lua", br#"
    ///     function join(words, separator) return table.concat(words, separator) end
    ///     function on_ready() ready = true end
    /// "#)?;
    /// let joined: String = vm.call_global("join", (vec!["a", "b"], "-"))?;
    /// assert_eq!(joined, "a-b");
    ///
    /// vm.call_global::<()>("on_ready", ())?;
    /// assert!(vm.global::<bool>("ready")?);
    /// # Ok(())
    /// # }
    /// ```
    pub fn call_global<T: FromArg>(
        &mut self,
        name: &str,
        args: impl IntoSink,
    ) -> Result<T, InteropError> {
        self.run_as_current(|state, frame| {
            // SAFETY: the state is open, and only this method uses its stack
            unsafe {
                if lua_push_script_global(state, name) != LUA_TFUNCTION {
                    return Err(InteropError::string(format!(
                        "there is no global function `{name}`"
                    )));
                }
                // function
                let args = lua_push_args(state, frame, args)?; // function args..
                let status = lua_call_script(state, args, 1); // result or error
                lua_read_result(state, status, frame) //
            }
        })
    }

    /// The bytes allocated by Lua, garbage included.
    pub fn used_memory(&self) -> usize {
        self.data().used.get()
    }

    /// Scripts allocating past `limit` bytes get a "not enough memory" error, after a full garbage collection. The limit
    /// is soft: Rust code called by scripts can go over it. `None`, the default, is no limit.
    ///
    /// Lua 5.1, LuaJIT and Luau only collect garbage after the error, so there garbage counts too. In 5.2 to 5.4 this collection
    /// doesn't free references and functions from Rust, so that garbage counts everywhere.
    ///
    /// ```
    /// # use bevy_mod_scripting_bindings::InteropError;
    /// # use bevy_mod_scripting_lua::LuaVM;
    /// # fn setup(vm: &mut LuaVM) -> Result<(), InteropError> {
    /// // a megabyte more than it uses now
    /// vm.set_memory_limit(Some(vm.used_memory() + 1024 * 1024));
    ///
    /// let error = vm.exec("a.lua", b"text = ('x'):rep(10000000)").unwrap_err();
    /// assert!(error.to_string().contains("not enough memory"));
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_memory_limit(&mut self, limit: Option<usize>) {
        self.data().limit.set(limit.unwrap_or(usize::MAX));
    }

    /// Stops scripts which run for longer than `limit`, with an error they can't catch. `None`, the default, is no limit.
    ///
    /// The time starts whenever Rust calls the script: to load it, for each callback, and for each call in here. It includes what the
    /// script calls: Rust functions, which aren't interrupted themselves, and other scripts, which have their own limits.
    ///
    /// ```
    /// # use bevy_mod_scripting_bindings::InteropError;
    /// # use bevy_mod_scripting_lua::LuaVM;
    /// # use std::time::Duration;
    /// # fn setup(vm: &mut LuaVM) -> Result<(), InteropError> {
    /// vm.set_time_limit(Some(Duration::from_millis(5)));
    /// vm.set_memory_limit(Some(16 * 1024 * 1024));
    ///
    /// let error = vm.exec("a.lua", b"while true do pcall(error) end").unwrap_err();
    /// assert!(error.to_string().contains("a.lua:1: the script ran for longer than 5ms"));
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// This replaces the callback of [`LuaVM::set_interrupt`], which says what it costs, and what isn't interrupted.
    pub fn set_time_limit(&mut self, limit: Option<Duration>) {
        let Some(limit) = limit else {
            return self.remove_interrupt();
        };
        self.set_interrupt(move |elapsed| match elapsed > limit {
            true => Err(InteropError::string(format!(
                "the script ran for longer than {limit:?}"
            ))),
            false => Ok(()),
        });
    }

    /// Calls `interrupt` again and again while scripts run, with how long they have been running (see [`LuaVM::set_time_limit`]). An error
    /// stops the script, which can't catch it.
    ///
    /// ```
    /// # use bevy_mod_scripting_bindings::InteropError;
    /// # use bevy_mod_scripting_lua::LuaVM;
    /// # use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
    /// # fn setup(vm: &mut LuaVM) -> Result<(), InteropError> {
    /// let is_closing = Arc::new(AtomicBool::new(false));
    /// let closing = is_closing.clone();
    /// vm.set_interrupt(move |_elapsed| match closing.load(Ordering::Relaxed) {
    ///     true => Err(InteropError::str("the app is closing")),
    ///     false => Ok(()),
    /// });
    /// vm.exec("a.lua", b"for i = 1, 100000 do end")?;
    ///
    /// is_closing.store(true, Ordering::Relaxed);
    /// let error = vm.exec("a.lua", b"while true do end").unwrap_err();
    /// assert!(error.to_string().contains("the app is closing"));
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// It is called about every 100 instructions (in Luau every 100 loops and calls), and every 256 KB allocated. It can't call scripts
    /// of this VM. Set it before scripts run, i.e. in an initializer: from Lua 5.1 to 5.4, coroutines which exist already aren't
    /// interrupted.
    ///
    /// While one is set, scripts run slower. Tight loops take up to 3 times as long, except in LuaJIT: it can only interrupt code it doesn't
    /// compile, which can take over 25 times as long.
    ///
    /// Functions of Lua itself aren't interrupted, the script is stopped after they return. Most take about as long as reading the memory
    /// they are given, so set a [memory limit](LuaVM::set_memory_limit) too. But some can be made to run forever, like
    /// `string.rep("", 1e18)`: the feature `strict_sandbox` keeps scripts from doing that.
    pub fn set_interrupt(
        &mut self,
        interrupt: impl FnMut(Duration) -> Result<(), InteropError> + Send + 'static,
    ) {
        self.data().interrupts.set(Some(Box::new(interrupt)));
        // SAFETY: the state is open, and no script is running
        unsafe { lua_set_interrupted(self.state(), true) };
    }

    /// Removes the callback of [`LuaVM::set_interrupt`], or the limit of [`LuaVM::set_time_limit`].
    pub fn remove_interrupt(&mut self) {
        self.data().interrupts.set(None);
        // SAFETY: the state is open, and no script is running
        unsafe { lua_set_interrupted(self.state(), false) };
    }

    /// Collects all garbage now, and drops the Rust values scripts don't use any more.
    ///
    /// ```
    /// # use bevy_mod_scripting_bindings::InteropError;
    /// # use bevy_mod_scripting_lua::LuaVM;
    /// # fn setup(vm: &mut LuaVM) -> Result<(), InteropError> {
    /// vm.exec("a.lua", b"text = ('x'):rep(1000000)")?;
    /// vm.set_global("text", ())?;
    /// let before = vm.used_memory();
    /// vm.collect_garbage();
    /// assert!(vm.used_memory() < before);
    /// # Ok(())
    /// # }
    /// ```
    pub fn collect_garbage(&mut self) {
        self.data().remove_released();
        // SAFETY: the state is open, and no script is running
        unsafe { lua_gc(self.state(), LUA_GCCOLLECT, 0) };
    }

    /// Runs `run` as the current script, if there is one, and removes what it leaves on the stack.
    fn run_as_current<R>(
        &mut self,
        run: impl FnOnce(*mut lua_State, &Frame<'_>) -> Result<R, InteropError>,
    ) -> Result<R, InteropError> {
        let world = ThreadWorldContainer::try_get_context().map(|context| context.world);
        let script = world.ok().and_then(|world| world.current_attachment().0);
        let state = self.state();
        let result = self.enter(script.as_ref(), |_, frame| run(state, frame));
        // SAFETY: the state is open, and nothing else uses its stack: that needs the VM, which this borrows
        unsafe { lua_settop(state, 0) };
        result.and_then(|result| result).map_err(attach_traceback)
    }
}

/// What Lua calls the code of a file named `name`.
fn file_name(name: &str) -> Result<CString, InteropError> {
    CString::new(format!("@{name}")).map_err(InteropError::external)
}
