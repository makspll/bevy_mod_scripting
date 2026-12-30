//! Whether to stop a running script. A callback decides that. It is called
//! - by Lua every [`INSTRUCTIONS`], see [`lua_interrupt`](crate::stack::interrupts::lua_interrupt).
//! - by the allocator every [`BYTES`]. Few instructions can copy a lot of memory, and from Lua 5.1 to 5.4 each coroutine counts its own
//!   instructions, so scripts could always use a new one before the old one is interrupted.

use std::{
    cell::{Cell, RefCell},
    ffi::c_int,
    mem,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    time::Duration,
};

use bevy_mod_scripting_bindings::{FunctionError, InteropError};
use bevy_platform::time::Instant;

use crate::vm::VmData;

/// How many instructions a script runs between two calls of the callback. In Luau only loops, calls and pattern matching count.
///
/// 1000 wouldn't make scripts any faster, but slow instructions like searching a long string would take ten times longer to stop.
pub(crate) const INSTRUCTIONS: c_int = 100;

/// How many bytes a script allocates between two calls of the callback.
pub(crate) const BYTES: usize = 256 * 1024;

/// Decides whether to stop a script, given how long it has been running.
pub(crate) type Interrupt = Box<dyn FnMut(Duration) -> Result<(), InteropError> + Send>;

#[derive(Clone, Copy, PartialEq)]
enum State {
    Running,
    /// Stopped by the allocator, which doesn't know where. So Lua gets to raise the error first, with a traceback
    Stopping,
    /// All allocations of the script fail
    Stopped,
}

/// The callback of a VM, and what it said about the running script.
pub(crate) struct Interrupts {
    /// Whether there is a callback
    is_set: Cell<bool>,
    /// Taken while it runs
    interrupt: Cell<Option<Interrupt>>,
    /// When Rust called the script
    started: Cell<Instant>,
    /// The bytes allocated since the last call of the callback
    allocated: Cell<usize>,
    /// The calls of [`Interrupts::count_call`] since the last call of the callback
    #[cfg(any(
        feature = "luau",
        all(
            feature = "strict_sandbox",
            not(any(feature = "lua53", feature = "lua54"))
        )
    ))]
    calls: Cell<c_int>,
    state: Cell<State>,
    /// Why the script was stopped, and where if that is known
    error: RefCell<Option<Arc<FunctionError>>>,
}

impl Interrupts {
    pub(crate) fn new() -> Self {
        Self {
            is_set: Cell::new(false),
            interrupt: Cell::new(None),
            started: Cell::new(Instant::now()),
            allocated: Cell::new(0),
            #[cfg(any(
                feature = "luau",
                all(
                    feature = "strict_sandbox",
                    not(any(feature = "lua53", feature = "lua54"))
                )
            ))]
            calls: Cell::new(0),
            state: Cell::new(State::Running),
            error: RefCell::new(None),
        }
    }

    /// Sets or removes the callback.
    pub(crate) fn set(&self, interrupt: Option<Interrupt>) {
        self.is_set.set(interrupt.is_some());
        self.interrupt.set(interrupt);
    }

    #[cfg(not(feature = "luau"))]
    pub(crate) fn is_set(&self) -> bool {
        self.is_set.get()
    }

    /// Rust calls a script, which isn't stopped yet. Returns whether the one before was.
    #[inline]
    pub(crate) fn start(&self) -> bool {
        if self.is_set.get() {
            self.started.set(Instant::now());
        }
        self.state.replace(State::Running) != State::Running
    }

    /// Why the running script was stopped, if it was. Lua's own error is just "not enough memory".
    pub(crate) fn error(&self) -> Option<InteropError> {
        match self.state.get() {
            State::Running => None,
            _ => self.error.borrow().clone().map(InteropError::Function),
        }
    }

    /// Whether an allocation of the running script has to fail.
    #[inline]
    pub(crate) fn fails(&self, data: &VmData, bytes: usize) -> bool {
        self.is_set.get() && self.count_allocation(data, bytes)
    }

    fn count_allocation(&self, data: &VmData, bytes: usize) -> bool {
        let allocated = self.allocated.get().saturating_add(bytes);
        self.allocated.set(allocated);
        if allocated >= BYTES {
            match self.state.get() {
                State::Running if self.stops(data) => self.state.set(State::Stopping),
                State::Running => {}
                _ => self.state.set(State::Stopped),
            }
            self.allocated.set(0);
        }
        self.state.get() == State::Stopped
    }

    /// Whether [`Interrupts::stops`] has to be called for this loop or call.
    #[cfg(any(
        feature = "luau",
        all(
            feature = "strict_sandbox",
            not(any(feature = "lua53", feature = "lua54"))
        )
    ))]
    pub(crate) fn count_call(&self) -> bool {
        let count = self.calls.get() + 1;
        let is_due = count >= INSTRUCTIONS || self.state.get() != State::Running;
        self.calls.set(if is_due { 0 } else { count });
        is_due
    }

    /// Whether the callback stops the script now, or did before.
    pub(crate) fn stops(&self, data: &VmData) -> bool {
        if self.state.get() != State::Running {
            return true;
        }
        let Some(mut interrupt) = self.interrupt.take() else {
            return false;
        };
        let elapsed = self.started.get().elapsed();
        let mut result = Ok(());
        // like a drop: Lua can be in the middle of something, so the callback can't call scripts of this VM
        data.run_drop(|| {
            let called = catch_unwind(AssertUnwindSafe(|| interrupt(elapsed)));
            result = called.unwrap_or_else(|panic| {
                // dropping what it carries can panic again
                mem::forget(panic);
                Err(InteropError::str("the interrupt panicked"))
            });
        });
        self.interrupt.set(Some(interrupt));
        let Err(error) = result else {
            return false;
        };
        self.error.replace(Some(Arc::new(FunctionError {
            function: None,
            location: None,
            error,
        })));
        true
    }

    /// Lets all allocations of the script fail from now on. `describe` can add to the error if they didn't already.
    pub(crate) fn stop(&self, describe: impl FnOnce(&mut FunctionError)) {
        if self.state.replace(State::Stopped) == State::Stopped {
            return;
        }
        if let Some(error) = self.error.borrow_mut().as_mut().and_then(Arc::get_mut) {
            describe(error);
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::{LuaGlobals, LuaVM};

    #[test]
    fn scripts_cannot_outlive_their_limit() {
        let mut vm = LuaVM::new(&LuaGlobals::default(), &Default::default()).unwrap();
        vm.set_memory_limit(Some(64 * 1024 * 1024));
        vm.exec("a.lua", b"function spin() while true do end end")
            .unwrap();
        for source in [
            "\nspin()",
            // catching the error doesn't help
            "while true do pcall(spin) end",
            "local function nest(depth) if depth > 0 then pcall(nest, depth - 1) end spin() end
            while true do pcall(nest, 150) end",
            // nor do message handlers, which run inside of a hook
            "while true do xpcall(spin, spin) xpcall(error, spin) end",
            // each coroutine counts its own instructions, these are done before they are interrupted
            "local function tree(depth)
                if depth == 0 then for i = 1, 200 do end return end
                for i = 1, 60 do pcall(coroutine.wrap(tree), depth - 1) end
            end
            tree(100)",
            "while true do coroutine.resume(coroutine.create(spin)) end",
            // called by C functions
            "while true do pcall(table.sort, { 3, 2, 1 }, spin) pcall(string.gsub, 'x', '.', spin) end",
            "while true do pcall(tostring, setmetatable({}, { __tostring = spin })) end",
            // few instructions, but slow ones
            "local s = ('x'):rep(10000000) local n = 0 while true do local t = s .. n n = n + 1 end",
            // C functions which would never return
            #[cfg(feature = "strict_sandbox")]
            "while true do string.rep('', 1e18) end",
            #[cfg(feature = "strict_sandbox")]
            "local huge = setmetatable({}, { __len = function() return 2^53 end })
            while true do
                pcall(table.insert, huge, 1, 1) pcall(table.remove, huge, 1) pcall(table.sort, huge, getmetatable)
                pcall(table.move or spin, {}, 1, 1e18, 2)
                getmetatable('').__index = string.rep
                pcall(table.concat, setmetatable({}, { __index = '' }), '', 1, 1e18)
            end",
            #[cfg(feature = "strict_sandbox")]
            "while true do
                local rep = string.rep
                pcall(string.find, rep('a', 3000), rep('.-', 8) .. 'b')
                pcall(string.find, rep('a', 1000), 'a-a-b')
                pcall(string.find, rep('a', 5000000), rep('a', 2500000) .. 'b', 1, true)
                pcall(table.insert, {}, -2000000000, 1)
            end",
        ] {
            vm.set_time_limit(Some(Duration::from_millis(10)));
            let error = vm.exec("a.lua", source.as_bytes()).unwrap_err().to_string();
            assert!(
                error.contains("ran for longer than 10ms"),
                "{source}: {error}"
            );
            // the next one starts over
            vm.set_time_limit(Some(Duration::from_secs(60)));
            vm.exec("a.lua", b"local t = {} for i = 1, 1000 do t[i] = { i } end")
                .unwrap();
        }
        vm.set_time_limit(Some(Duration::from_millis(10)));
        let error = vm.exec("a.lua", b"\nspin()").unwrap_err();
        assert!(error.to_string().contains("stack traceback"), "{error}");
        assert_eq!(error.location().unwrap().line, 1);

        vm.set_time_limit(None);
        vm.exec("a.lua", b"for i = 1, 1000000 do local t = {} end")
            .unwrap();

        let mut calls = 0;
        vm.set_interrupt(move |_| {
            calls += 1;
            match calls {
                1..3 => Ok(()),
                3 => Err(InteropError::str("the third")),
                _ => panic!("oh no"),
            }
        });
        for expected in ["the third", "the interrupt panicked"] {
            let error = vm.exec("a.lua", b"spin()").unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        }

        // LuaJIT's `load` catches this error too, and leaves hooks turned off
        vm.set_time_limit(Some(Duration::from_millis(10)));
        vm.exec("a.lua", b"pcall(load or error, spin) spin()")
            .unwrap_err();

        // sorting is interrupted where it can be quadratic
        #[cfg(all(
            feature = "strict_sandbox",
            any(feature = "lua51", feature = "lua52", feature = "luajit")
        ))]
        {
            use std::sync::atomic::{AtomicUsize, Ordering};

            let calls = Arc::new(AtomicUsize::new(0));
            let counted = calls.clone();
            vm.set_interrupt(move |_| {
                counted.fetch_add(1, Ordering::Relaxed);
                Ok(())
            });
            vm.exec(
                "a.lua",
                b"list = {} for i = 1, 10000 do list[i] = i * 7919 % 10007 end",
            )
            .unwrap();
            calls.store(0, Ordering::Relaxed);
            let sort = b"table.sort(list) for i = 2, 100 do assert(list[i - 1] < list[i]) end";
            vm.exec("a.lua", sort).unwrap();
            assert!(calls.load(Ordering::Relaxed) > 1000);
        }
        assert_eq!(vm.stack_len(), 0);
    }
}
