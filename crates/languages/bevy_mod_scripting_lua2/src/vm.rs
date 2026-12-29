//! The Lua VM: opening and closing it, its memory, and running code in it.

use std::{
    alloc::{Layout, alloc, dealloc, handle_alloc_error, realloc},
    cell::Cell,
    ffi::{CString, c_int, c_void},
    ptr::{NonNull, null_mut},
    sync::Arc,
};

use bevy_mod_scripting_bindings::{Functions, InteropError};
use mlua_sys::*;

use crate::{
    LuaGlobals,
    stack::{
        call::{lua_pop_error, lua_run_source},
        globals::{lua_add_builtins, lua_install_globals},
    },
};

/// A Lua VM, one per context. Core keeps it behind a mutex, so it only has to be `Send`.
pub struct LuaVM {
    /// The main thread. Functions called by Lua use the `lua_State` they are given instead, it can be a coroutine's.
    state: NonNull<lua_State>,
    /// Owned, boxed because the allocator keeps a pointer to it
    memory: NonNull<Memory>,
    /// Lua's functions point into it. Never changes, and dropped after the state is closed.
    functions: Arc<Functions>,
}

// SAFETY: the VM owns its state and memory, and hands out no pointers to them. Every Rust value stored in the VM must be
// `Send` too.
unsafe impl Send for LuaVM {}

impl LuaVM {
    /// Opens a VM whose scripts can use `globals`, and the builtins of `functions`.
    pub fn new(globals: &LuaGlobals, functions: Arc<Functions>) -> Result<Self, InteropError> {
        let memory = NonNull::from(Box::leak(Box::new(Memory {
            used: Cell::new(0),
            limit: Cell::new(usize::MAX),
            in_script: Cell::new(false),
        })));
        // SAFETY: `memory` outlives the state, see `drop`
        let state = unsafe { lua_newstate(allocate, memory.as_ptr().cast()) };
        let Some(state) = NonNull::new(state) else {
            // `allocate` never fails outside of scripts
            handle_alloc_error(Layout::new::<lua_State>())
        };
        let vm = Self {
            state,
            memory,
            functions,
        };
        let state = vm.state.as_ptr();
        // SAFETY: a new state
        if let Err(name) = unsafe { lua_install_globals(state, globals.rules()) } {
            return Err(InteropError::string(format!("Lua has no global `{name}`")));
        }
        // SAFETY: the state is open, and `vm` keeps the functions until it is closed
        unsafe { lua_add_builtins(state, &vm.functions) };
        Ok(vm)
    }

    /// The bytes allocated by Lua, garbage included.
    pub fn used_memory(&self) -> usize {
        self.memory().used.get()
    }

    /// Scripts allocating past `limit` bytes get a "not enough memory" error, after a full garbage collection. The limit
    /// is soft: Rust code called by scripts can go over it. `None`, the default, is no limit.
    pub fn set_memory_limit(&mut self, limit: Option<usize>) {
        self.memory().limit.set(limit.unwrap_or(usize::MAX));
    }

    /// Runs Lua source code, `name` is what errors call it. Bytecode is rejected, as it can break memory safety.
    pub fn exec(&mut self, name: &str, source: &[u8]) -> Result<(), InteropError> {
        // `@` marks a file name
        let name = CString::new(format!("@{name}")).map_err(InteropError::external)?;
        let state = self.state.as_ptr();
        // SAFETY: the state is open, and only this method uses its stack
        let status = self.in_script(|| unsafe { lua_run_source(state, &name, source) });
        if status == LUA_OK {
            return Ok(());
        }
        // SAFETY: `lua_run_source` pushed an error
        Err(InteropError::string(unsafe { lua_pop_error(state) }))
    }

    fn memory(&self) -> &Memory {
        // SAFETY: freed in `drop`, and only shared references to it exist
        unsafe { self.memory.as_ref() }
    }

    /// Applies the memory limit while `run` runs. `run` must catch Lua errors: one passing through would skip the reset.
    fn in_script(&self, run: impl FnOnce() -> c_int) -> c_int {
        let was_in_script = self.memory().in_script.replace(true);
        let status = run();
        self.memory().in_script.set(was_in_script);
        status
    }
}

impl Drop for LuaVM {
    fn drop(&mut self) {
        // SAFETY: nothing uses the state after this, and closing it frees everything allocated through `memory`
        unsafe {
            lua_close(self.state.as_ptr());
            drop(Box::from_raw(self.memory.as_ptr()));
        }
    }
}

/// What the allocator knows about a VM's memory.
struct Memory {
    used: Cell<usize>,
    limit: Cell<usize>,
    /// Whether Lua errors are allowed: a failed allocation raises one, which must not jump over Rust code. So functions
    /// called by scripts have to unset this while they run.
    in_script: Cell<bool>,
}

/// Lifts the memory limit while `run` runs, for functions called by scripts. Lua can't raise memory errors in there, so `run`
/// can have things to drop.
///
/// # Safety
/// `state` is of a [`LuaVM`]. `run` doesn't unwind or raise Lua errors: both would skip the reset.
pub(crate) unsafe fn outside_script<R>(state: *mut lua_State, run: impl FnOnce() -> R) -> R {
    let mut memory = null_mut();
    // SAFETY: promised by the caller, `LuaVM` opens states with a `Memory` it frees after closing them
    let memory = unsafe {
        lua_getallocf(state, &mut memory);
        &*memory.cast::<Memory>()
    };
    let was_in_script = memory.in_script.replace(false);
    let result = run();
    memory.in_script.set(was_in_script);
    result
}

/// The alignment `malloc` gives, which is what Lua expects.
const ALIGN: usize = 2 * size_of::<usize>();

/// Lua's allocator: allocates, resizes or (for a `new_size` of 0) frees. Returning null makes Lua collect all garbage, try
/// again, and then raise an error.
///
/// # Safety
/// `memory` is a [`Memory`], and `block` is null or was returned by this function for `old_size`.
unsafe extern "C" fn allocate(
    memory: *mut c_void,
    block: *mut c_void,
    old_size: usize,
    new_size: usize,
) -> *mut c_void {
    // SAFETY: promised by the caller
    let memory = unsafe { &*memory.cast::<Memory>() };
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
        let mut vm = LuaVM::new(&LuaGlobals::default(), Default::default()).unwrap();
        vm.exec("a.lua", b"x = 1").unwrap();
        for (source, expected) in [
            ("\nerror('oops')", "a.lua:2: oops"),
            ("x = = 1", "a.lua:1: unexpected symbol near '='"),
            ("error({})", "error is a table value"),
            ("\x1bLua", "attempt to load a binary chunk"),
        ] {
            let error = vm.exec("a.lua", source.as_bytes()).unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        }
        vm.exec("a.lua", b"assert(x == 1)").unwrap();
        // SAFETY: the state is open
        assert_eq!(unsafe { lua_gettop(vm.state.as_ptr()) }, 0);
    }

    #[test]
    fn memory_limit_only_applies_to_scripts() {
        const MB: usize = 1024 * 1024;
        let mut vm = LuaVM::new(&LuaGlobals::default(), Default::default()).unwrap();
        vm.set_memory_limit(Some(MB));
        let fill = b"local t = {} while true do t[#t + 1] = ('x'):rep(1000) .. #t end";
        let error = vm.exec("a.lua", fill).unwrap_err();
        assert!(error.to_string().contains("not enough memory"), "{error}");
        assert!(vm.used_memory() <= MB);
        // garbage doesn't count, it is collected before giving up
        let garbage = b"for i = 1, 10000 do local s = ('x'):rep(1000) .. i end";
        vm.exec("a.lua", garbage).unwrap();

        // SAFETY: the state is open, and this isn't a script, so it can't raise an error
        unsafe { lua_newuserdatauv(vm.state.as_ptr(), 2 * MB, 0) };
        assert!(vm.used_memory() > 2 * MB);

        vm.set_memory_limit(None);
        vm.exec("a.lua", b"s = ('x'):rep(4 * 1024 * 1024)").unwrap();
    }

    #[test]
    fn closing_frees_everything() {
        let memory = Memory {
            used: Cell::new(0),
            limit: Cell::new(usize::MAX),
            in_script: Cell::new(false),
        };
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
