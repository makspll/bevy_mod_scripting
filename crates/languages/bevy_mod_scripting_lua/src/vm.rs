//! The Lua VM: opening and closing it, its memory, and running code in it.

use std::{
    alloc::{Layout, alloc, dealloc, handle_alloc_error, realloc},
    cell::{Cell, RefCell},
    ffi::{CString, c_int, c_void},
    mem,
    ptr::{NonNull, null, null_mut},
    sync::{Arc, Mutex, PoisonError},
};

use bevy_mod_scripting_asset::Language;
use bevy_mod_scripting_bindings::{Args, Callable, Frame, InteropError, Sink, WorldExtensions};
use bevy_mod_scripting_core::script::{ScriptContexts, WeakScriptContexts};
use bevy_mod_scripting_script::ScriptAttachment;
use bevy_mod_scripting_world::ThreadWorldContainer;
use mlua_sys::*;

use crate::{
    LuaGlobals, LuaScriptingPlugin,
    stack::{
        call::{
            lua_add_message_handler, lua_call_script, lua_pop_error, lua_push_call, lua_run_source,
        },
        functions::lua_add_callable_metatable,
        globals::{lua_install_globals, lua_set_script_global},
        operators::lua_add_operators,
        references::lua_add_references,
        table::lua_reserve,
        types::lua_add_types,
        value::{LuaValue, lua_pop_value, lua_push},
    },
};

/// A Lua VM, one per context. Core keeps it behind a mutex, so it only has to be `Send`.
pub struct LuaVM {
    /// The main thread. Functions called by Lua use the `lua_State` they are given instead, it can be a coroutine's.
    state: NonNull<lua_State>,
    /// Owned, boxed because the allocator keeps a pointer to it
    data: NonNull<VmData>,
}

// SAFETY: the VM owns its state and memory, and hands out no pointers to them. Every Rust value stored in the VM must be
// `Send` too.
unsafe impl Send for LuaVM {}

impl LuaVM {
    /// Opens a VM whose scripts can use `globals`. Its functions find it in `contexts` when they are called later.
    pub fn new(
        globals: &LuaGlobals,
        contexts: &ScriptContexts<LuaScriptingPlugin>,
    ) -> Result<Self, InteropError> {
        let data = NonNull::from(Box::leak(Box::new(VmData::new(contexts))));
        // SAFETY: `data` outlives the state, see `drop`
        let state = unsafe { lua_newstate(allocate, data.as_ptr().cast()) };
        let Some(state) = NonNull::new(state) else {
            // `allocate` never fails outside of scripts
            handle_alloc_error(Layout::new::<lua_State>())
        };
        let vm = Self { state, data };
        let state = vm.state.as_ptr();
        vm.data().state.set(state);
        // SAFETY: a new state
        if let Err(name) = unsafe { lua_install_globals(state, globals.rules()) } {
            return Err(InteropError::string(format!("Lua has no global `{name}`")));
        }
        // SAFETY: the state is open
        unsafe {
            lua_add_message_handler(state);
            lua_add_callable_metatable(state);
            #[cfg(feature = "lua51")]
            crate::stack::functions::lua_add_empty_function(state);
            #[cfg(any(feature = "lua51", feature = "lua52", feature = "lua53"))]
            crate::stack::call::lua_add_error_text(state);
            lua_add_operators(state);
            lua_add_types(state);
            lua_add_references(state);
            // The default mode counts references as in use for one more cycle after finalising them. If a script makes little other
            // garbage, each cycle then starts later than the last, and memory grows without bound.
            #[cfg(feature = "lua54")]
            lua_gc(state, LUA_GCGEN, 0, 0);
        }
        Ok(vm)
    }

    /// Gives scripts `function` as the global `name`.
    pub(crate) fn set_global_function(
        &mut self,
        name: &str,
        function: Arc<dyn Callable>,
    ) -> Result<(), InteropError> {
        let state = self.state.as_ptr();
        // SAFETY: the state is open, and no script is running
        unsafe {
            lua_push(state, LuaValue::Function(function))?; // function
            lua_set_script_global(state, name); //
        }
        Ok(())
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
    pub fn set_memory_limit(&mut self, limit: Option<usize>) {
        self.data().limit.set(limit.unwrap_or(usize::MAX));
    }

    /// Runs Lua source code, `name` is what errors call it. Bytecode is rejected, as it can break memory safety.
    pub fn exec(&mut self, name: &str, source: &[u8]) -> Result<(), InteropError> {
        // `@` marks a file name
        let name = CString::new(format!("@{name}")).map_err(InteropError::external)?;
        let state = self.state.as_ptr();
        let world = ThreadWorldContainer::try_get_context().map(|context| context.world);
        let script = world.ok().and_then(|world| world.current_attachment().0);
        let status = self.enter(script.as_ref(), |_, _| {
            // SAFETY: the state is open, and only this method uses its stack
            unsafe { lua_run_source(state, &name, source) }
        })?;
        if status == LUA_OK {
            return Ok(());
        }
        // SAFETY: `lua_run_source` pushed an error
        let message = unsafe { lua_pop_error(state) };
        Err(attach_traceback(InteropError::string(message)))
    }

    /// Calls the global function `name` as `script`, and writes its first result into `result`. Nothing happens if scripts
    /// didn't define it.
    pub(crate) fn call(
        &mut self,
        script: &ScriptAttachment,
        name: &str,
        args: &dyn Args,
        result: &mut dyn Sink,
    ) -> Result<(), InteropError> {
        let state = self.state.as_ptr();
        // SAFETY: the state is open, and only this method uses its stack: `args` and `result` can't, this borrows the VM
        unsafe {
            let Some(args) = lua_push_call(state, name, args)? else {
                return Ok(());
            };
            let called = self.enter(Some(script), |_, _| {
                // pops the call, and pushes a result or an error
                match lua_call_script(state, args, 1) {
                    LUA_OK => lua_pop_value(state, result),
                    _ => Err(InteropError::string(lua_pop_error(state))),
                }
            });
            called
                .unwrap_or_else(|error| {
                    lua_settop(state, 0);
                    Err(error)
                })
                .map_err(attach_traceback)
        }
    }

    /// How many values are on the stack, 0 between calls.
    #[cfg(test)]
    pub(crate) fn stack_len(&self) -> c_int {
        // SAFETY: the state is open
        unsafe { lua_gettop(self.state.as_ptr()) }
    }

    fn data(&self) -> &VmData {
        // SAFETY: freed in `drop`, and only shared references to it exist
        unsafe { self.data.as_ref() }
    }

    pub(crate) fn shared(&self) -> &Arc<VmShared> {
        &self.data().shared
    }

    /// Runs `run` with the VM entered for `script` on this thread, which can use [`VmData::run_script`]. Builds one frame for all the
    /// functions the script calls in there. Fails without running it if there is no frame for the current world.
    pub(crate) fn enter<R>(
        &self,
        script: Option<&ScriptAttachment>,
        run: impl FnOnce(&VmData, &Frame<'_>) -> R,
    ) -> Result<R, InteropError> {
        /// Restored on drop, as `run` can panic
        struct Entered;

        impl Drop for Entered {
            fn drop(&mut self) {
                ENTERED.with_borrow_mut(Vec::pop);
            }
        }

        with_frame(|frame| {
            let data = self.data();
            data.remove_released();
            ENTERED.with_borrow_mut(|entered| {
                if entered.is_empty() {
                    TRACEBACK.take();
                }
                entered.push(self.data);
            });
            let _entered = Entered;
            data.run_in_frame(frame, || data.run_as(script, || run(data, frame)))
        })
    }
}

impl Drop for LuaVM {
    fn drop(&mut self) {
        // SAFETY: nothing uses the state after this, and closing it frees everything allocated through `data`
        unsafe {
            lua_close(self.state.as_ptr());
            drop(Box::from_raw(self.data.as_ptr()));
        }
    }
}

thread_local! {
    /// The VMs entered on this thread, innermost last. Pointers are valid while they are in here.
    static ENTERED: RefCell<Vec<NonNull<VmData>>> = const { RefCell::new(Vec::new()) };

    /// How many [`VmData::run_script`] are running on this thread, inside of each other. Lua's own limits are per VM, but scripts
    /// calling each other share the native stack.
    static DEPTH: Cell<usize> = const { Cell::new(0) };

    /// Of the last error a script didn't catch itself. Shared by the VMs, as errors go through several when scripts call each
    /// other.
    static TRACEBACK: Cell<Option<Box<Traceback>>> = const { Cell::new(None) };
}

/// Where an error came from.
struct Traceback {
    /// The text of the error, which the errors of outer scripts contain
    message: String,
    traceback: String,
}

/// Keeps the traceback of an error until it leaves the outermost script. An error which already went through an inner script has
/// one, which goes deeper: `is_text` is whether it can be such an error, they are always strings.
pub(crate) fn keep_traceback(
    message: String,
    is_text: bool,
    make_traceback: impl FnOnce() -> String,
) {
    let kept = TRACEBACK.take().filter(|kept| {
        is_text && !kept.message.is_empty() && message.contains(kept.message.as_str())
    });
    TRACEBACK.set(Some(kept.unwrap_or_else(|| {
        Box::new(Traceback {
            message,
            traceback: make_traceback(),
        })
    })));
}

/// Adds the traceback of `error` as context when it leaves the outermost script. Inside of another one it would end up in the
/// message that script sees.
pub(crate) fn attach_traceback(error: InteropError) -> InteropError {
    if !ENTERED.with_borrow(Vec::is_empty) {
        return error;
    }
    match TRACEBACK.take() {
        Some(kept) if error.to_string().contains(&kept.message) => {
            error.with_context(kept.traceback)
        }
        _ => error,
    }
}

/// The part of a VM its functions share when Rust keeps them: it can be used on any thread, and outlives the VM.
pub(crate) struct VmShared {
    /// Weak, as contexts keep VMs which can keep functions
    contexts: WeakScriptContexts<LuaScriptingPlugin>,
    /// The registry keys of dropped functions, removed when the VM is entered next
    released: Mutex<Vec<c_int>>,
}

impl VmShared {
    /// The contexts the VM is in, unless the app is gone.
    pub(crate) fn contexts(&self) -> Option<ScriptContexts<LuaScriptingPlugin>> {
        self.contexts.upgrade()
    }

    /// Lets the VM remove a key from its registry.
    pub(crate) fn release(&self, key: c_int) {
        let mut released = self.released.lock().unwrap_or_else(PoisonError::into_inner);
        released.push(key);
    }
}

/// What the allocator and the functions called by scripts know about a VM. Reached from any of its `lua_State`s, as the
/// allocator's data.
pub(crate) struct VmData {
    /// The bytes allocated by Lua
    used: Cell<usize>,
    /// The most bytes scripts can allocate
    limit: Cell<usize>,
    /// Whether Lua errors are allowed: a failed allocation raises one, which must not jump over Rust code. So functions
    /// called by scripts have to unset this while they run.
    in_script: Cell<bool>,
    /// The [`Frame`] of the running script, borrowed by [`VmData::run_in_frame`]. Null if none is running.
    frame: Cell<*const c_void>,
    /// The state of the Rust function which is running, else the main thread. Calls into a waiting VM have to use it.
    state: Cell<*mut lua_State>,
    /// The script which is running in this VM, borrowed by [`VmData::run_as`]. The world's current one can be another, which a
    /// function of this one was passed to.
    script: Cell<*const ScriptAttachment>,
    /// How often scripts were run
    runs: Cell<usize>,
    /// Whether Lua is dropping a value. It is in the middle of collecting garbage, so no script can run in this VM: Luau crashes.
    is_dropping: Cell<bool>,
    shared: Arc<VmShared>,
}

impl VmData {
    fn new(contexts: &ScriptContexts<LuaScriptingPlugin>) -> Self {
        Self {
            used: Cell::new(0),
            limit: Cell::new(usize::MAX),
            in_script: Cell::new(false),
            frame: Cell::new(null()),
            state: Cell::new(null_mut()),
            script: Cell::new(null()),
            runs: Cell::new(0),
            is_dropping: Cell::new(false),
            shared: Arc::new(VmShared {
                contexts: contexts.downgrade(),
                released: Mutex::default(),
            }),
        }
    }

    /// The data of a state's VM.
    ///
    /// # Safety
    /// `state` is of a [`LuaVM`], which isn't dropped during `'a`.
    pub(crate) unsafe fn of<'a>(state: *mut lua_State) -> &'a Self {
        let mut data = null_mut();
        // SAFETY: promised by the caller, `LuaVM` opens states with a `VmData` it frees after closing them
        unsafe {
            lua_getallocf(state, &mut data);
            &*data.cast()
        }
    }

    /// The data of `vm` if it is entered on this thread. Valid until that [`LuaVM::enter`] returns.
    pub(crate) fn entered(vm: &Arc<VmShared>) -> Option<NonNull<Self>> {
        ENTERED.with_borrow(|entered| {
            let is_vm = |data: &&NonNull<Self>| {
                // SAFETY: pointers in there are valid
                Arc::ptr_eq(unsafe { &data.as_ref().shared }, vm)
            };
            entered.iter().rev().find(is_vm).copied()
        })
    }

    pub(crate) fn shared(&self) -> &Arc<VmShared> {
        &self.shared
    }

    pub(crate) fn state(&self) -> *mut lua_State {
        self.state.get()
    }

    /// The script which is running, if it is known.
    pub(crate) fn script(&self) -> Option<&ScriptAttachment> {
        // SAFETY: null, or set by `run_as`, which is still running then and borrows it until it resets this
        unsafe { self.script.get().as_ref() }
    }

    /// Runs `run` with `script` as the running one.
    pub(crate) fn run_as<R>(
        &self,
        script: Option<&ScriptAttachment>,
        run: impl FnOnce() -> R,
    ) -> R {
        /// Restored on drop, as `run` can panic
        struct Restore<'a>(&'a VmData, *const ScriptAttachment);

        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                self.0.script.set(self.1);
            }
        }

        let script = script.map_or(null(), |script| &raw const *script);
        let _restore = Restore(self, self.script.replace(script));
        run()
    }

    /// How often scripts were run, to notice that one could have changed something.
    pub(crate) fn runs(&self) -> usize {
        self.runs.get()
    }

    /// The frame of the running script.
    pub(crate) fn frame(&self) -> Option<&Frame<'_>> {
        // SAFETY: null, or set by `run_in_frame`, which is still running then and borrows it until it resets this
        unsafe { self.frame.get().cast::<Frame<'_>>().as_ref() }
    }

    /// Runs `run` with `frame` as the one the functions called by scripts get.
    pub(crate) fn run_in_frame<R>(&self, frame: &Frame<'_>, run: impl FnOnce() -> R) -> R {
        /// Restored on drop, as `run` can panic
        struct Restore<'a>(&'a VmData, *const c_void);

        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                self.0.frame.set(self.1);
            }
        }

        let _restore = Restore(self, self.frame.replace((&raw const *frame).cast()));
        run()
    }

    /// Runs `run`, which runs script code and returns its status, with the memory limit. It must catch Lua errors: one passing
    /// through would skip the reset.
    pub(crate) fn run_script(&self, run: impl FnOnce() -> c_int) -> c_int {
        self.runs.set(self.runs.get().wrapping_add(1));
        let was_in_script = self.in_script.replace(true);
        let depth = DEPTH.get();
        DEPTH.set(depth + 1);
        let status = run();
        DEPTH.set(depth);
        self.in_script.set(was_in_script);
        #[cfg(any(feature = "lua51", feature = "luajit", feature = "luau"))]
        if status == LUA_ERRMEM {
            // the others do this before failing. Without it, the next allocation would fail too
            // SAFETY: the state is open, and no script is running
            unsafe { lua_gc(self.state(), LUA_GCCOLLECT, 0) };
        }
        status
    }

    /// Fails if Rust can't call a script now: while Lua drops a value, or if so many are waiting for each other that another one
    /// could overflow the native stack.
    pub(crate) fn check_call(&self) -> Result<(), InteropError> {
        // Luau couldn't call the message handler for the error of its own limit
        const MAX_DEPTH: usize = if cfg!(feature = "luau") { 190 } else { 200 };

        if self.is_dropping.get() {
            return Err(InteropError::str(
                "a script can't be called while Lua drops one of its values",
            ));
        }
        if DEPTH.get() >= MAX_DEPTH {
            return Err(InteropError::str("stack overflow"));
        }
        Ok(())
    }

    /// Runs `drop`, which drops a value for the garbage collector. It must not unwind.
    pub(crate) fn run_drop(&self, drop: impl FnOnce()) {
        let was_dropping = self.is_dropping.replace(true);
        drop();
        self.is_dropping.set(was_dropping);
    }

    /// Removes the functions Rust dropped from the registry, so that Lua can collect them.
    fn remove_released(&self) {
        let released = &self.shared.released;
        let keys = mem::take(&mut *released.lock().unwrap_or_else(PoisonError::into_inner));
        if keys.is_empty() {
            return;
        }
        // SAFETY: the state is open, no script is running, and each key is released once. If there is no slot for this above the
        // arguments of a call, it is one Lua keeps spare on full stacks (`EXTRA_STACK`)
        unsafe {
            let _ = lua_reserve(self.state(), 1);
            for key in keys {
                luaL_unref(self.state(), LUA_REGISTRYINDEX, key);
            }
        }
    }
}

/// Builds the frame of a script: the world and schema of this thread. Without a world, functions needing it fail.
fn with_frame<R>(run: impl FnOnce(&Frame<'_>) -> R) -> Result<R, InteropError> {
    let Ok(context) = ThreadWorldContainer::try_get_context() else {
        return Ok(run(&Frame::default().with_language(Language::Lua)));
    };
    let schema = context.world.script_schema()?;
    let frame = schema.frame(context.world.clone(), Language::Lua)?;
    Ok(run(&frame))
}

/// Lifts the memory limit while `run` runs, for functions called by scripts. Lua can't raise memory errors in there, so `run`
/// can have things to drop. It gets the frame of the running script, `None` if none is running.
///
/// # Safety
/// `state` is of a [`LuaVM`]. `run` doesn't unwind or raise Lua errors: both would skip the reset.
pub(crate) unsafe fn outside_script<R>(
    state: *mut lua_State,
    run: impl FnOnce(Option<&Frame<'_>>) -> R,
) -> R {
    // SAFETY: promised by the caller
    let data = unsafe { VmData::of(state) };
    let was_in_script = data.in_script.replace(false);
    let outer_state = data.state.replace(state);
    let result = run(data.frame());
    data.state.set(outer_state);
    data.in_script.set(was_in_script);
    result
}

/// The alignment `malloc` gives, which is what Lua expects.
const ALIGN: usize = 2 * size_of::<usize>();

/// Lua's allocator: allocates, resizes or (for a `new_size` of 0) frees. Returning null makes Lua collect all garbage, try
/// again, and then raise an error.
///
/// # Safety
/// `memory` is a [`VmData`], and `block` is null or was returned by this function for `old_size`.
unsafe extern "C" fn allocate(
    memory: *mut c_void,
    block: *mut c_void,
    old_size: usize,
    new_size: usize,
) -> *mut c_void {
    // SAFETY: promised by the caller
    let memory = unsafe { &*memory.cast::<VmData>() };
    // without a block, `old_size` is the type of the object to allocate
    let old_size = if block.is_null() { 0 } else { old_size };
    let used = memory.used.get() - old_size + new_size;
    let in_script = memory.in_script.get();

    if in_script && new_size > old_size && used > memory.limit.get() {
        return null_mut();
    }
    // SAFETY: `ALIGN` is a power of two, and Lua keeps sizes below `isize::MAX`
    let layout = |size| unsafe { Layout::from_size_align_unchecked(size, ALIGN) };
    // SAFETY: sizes are not 0 where they can't be, and `block` was allocated with `old_size`
    let new_block = unsafe {
        match (old_size, new_size) {
            (0, 0) => null_mut(),
            (0, _) => alloc(layout(new_size)),
            (_, 0) => {
                dealloc(block.cast(), layout(old_size));
                null_mut()
            }
            _ => realloc(block.cast(), layout(old_size), new_size),
        }
    };
    if new_block.is_null() && new_size > 0 {
        if in_script {
            return null_mut();
        }
        handle_alloc_error(layout(new_size));
    }
    memory.used.set(used);
    new_block.cast()
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn code_runs_and_errors_leave_the_vm_usable() {
        let mut vm = LuaVM::new(&LuaGlobals::default(), &Default::default()).unwrap();
        vm.exec("a.lua", b"x = 1").unwrap();
        let bytecode = if cfg!(feature = "luau") {
            "\x04"
        } else {
            "\x1bLua"
        };
        for (source, expected) in [
            ("\nerror('oops')", "a.lua:2: oops"),
            // the traceback says who called it
            ("function fail() error('oops') end\nfail()", "a.lua:2"),
            ("x = = 1", "a.lua:1: "),
            ("error({})", "error is a table value"),
            (bytecode, "attempt to load a binary chunk"),
        ] {
            let error = vm.exec("a.lua", source.as_bytes()).unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        }
        // loading isn't part of the script, but running it is
        vm.set_memory_limit(Some(0));
        for (source, expected) in [
            (bytecode, "binary chunk"),
            ("x = ('x'):rep(100000)", "not enough memory"),
        ] {
            let error = vm.exec("a.lua", source.as_bytes()).unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        }
        vm.set_memory_limit(None);
        vm.exec("a.lua", b"assert(x == 1)").unwrap();
        assert_eq!(vm.stack_len(), 0);
    }

    #[test]
    fn memory_limit_only_applies_to_scripts() {
        const MB: usize = 1024 * 1024;
        let mut vm = LuaVM::new(&LuaGlobals::default(), &Default::default()).unwrap();
        vm.set_memory_limit(Some(MB));
        let fill = b"local t = {} while true do t[#t + 1] = ('x'):rep(1000) .. #t end";
        let error = vm.exec("a.lua", fill).unwrap_err();
        assert!(error.to_string().contains("not enough memory"), "{error}");
        assert!(vm.used_memory() <= MB);
        // garbage doesn't count, it is collected before giving up
        #[cfg(any(feature = "lua52", feature = "lua53", feature = "lua54"))]
        vm.exec(
            "a.lua",
            b"for i = 1, 10000 do local s = ('x'):rep(1000) .. i end",
        )
        .unwrap();

        // SAFETY: the state is open, and this isn't a script, so it can't raise an error
        unsafe { lua_newuserdata(vm.state.as_ptr(), 2 * MB) };
        assert!(vm.used_memory() > 2 * MB);

        vm.set_memory_limit(None);
        vm.exec("a.lua", b"s = ('x'):rep(4 * 1024 * 1024)").unwrap();
    }

    #[test]
    fn closing_frees_everything() {
        let memory = VmData::new(&Default::default());
        // SAFETY: `memory` outlives the state
        unsafe {
            let state = lua_newstate(allocate, (&raw const memory).cast_mut().cast());
            lua_install_globals(state, LuaGlobals::default().rules()).unwrap();
            assert_eq!(lua_gettop(state), 0);
            assert!(memory.used.get() > 0);
            lua_close(state);
        }
        assert_eq!(memory.used.get(), 0);
    }
}
