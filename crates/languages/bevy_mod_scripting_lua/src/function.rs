//! Lua functions kept by Rust, and `register_callback`, which keeps them as the callbacks of a script.

use std::{any::Any, ffi::c_int, sync::Arc};

use bevy_ecs::world::WorldId;
use bevy_mod_scripting_bindings::{
    Args, Bound, Callable, CurrentScriptAttachment, Frame, FunctionCallContext, InteropError, Sink,
    WorldExtensions, call_bound,
};
use bevy_mod_scripting_core::{
    callbacks::ScriptCallbacks,
    event::CallbackLabel,
    handler::{ScriptingHandler, with_attachment},
};
use bevy_mod_scripting_script::ScriptAttachment;
use bevy_mod_scripting_world::WorldGuard;
use mlua_sys::LUA_MULTRET;

use crate::{
    LuaScriptingPlugin, LuaVM, pre_handle,
    stack::functions::lua_call_kept,
    vm::{VmData, VmShared, attach_traceback},
};

/// A function of a script, kept in the registry of its VM. Can be dropped on any thread, and after the VM is closed.
///
/// If its VM is entered on this thread, i.e. the script is waiting for the Rust code calling this, it is called right there.
/// Otherwise core has to enter the script first, like for a callback.
pub(crate) struct LuaFunction {
    vm: Arc<VmShared>,
    /// Where it is in the registry
    key: c_int,
    /// The script which passed it to Rust, `None` if it isn't known: without a world
    attachment: Option<ScriptAttachment>,
}

impl LuaFunction {
    /// The function kept as `key` by the entered VM of `data`, which it is removed from after this is dropped.
    pub(crate) fn new(data: &VmData, key: c_int) -> Self {
        Self {
            vm: data.shared().clone(),
            key,
            attachment: data.script().cloned(),
        }
    }

    /// `function` as a Lua function, if it is one.
    pub(crate) fn of(function: &dyn Callable) -> Option<&Self> {
        function.as_any()?.downcast_ref()
    }

    /// Whether it is a function of this VM.
    pub(crate) fn is_from(&self, vm: &Arc<VmShared>) -> bool {
        Arc::ptr_eq(&self.vm, vm)
    }

    pub(crate) fn key(&self) -> c_int {
        self.key
    }

    /// Calls the function, and writes the first `results` results into `sink` (all for `LUA_MULTRET`).
    fn call_for(
        &self,
        frame: &Frame<'_>,
        args: &dyn Args,
        results: c_int,
        sink: &mut dyn Sink,
    ) -> Result<(), InteropError> {
        match VmData::entered(&self.vm) {
            // SAFETY: it was entered further up the stack of this thread, so it isn't dropped before this returns
            Some(vm) => self.call_entered(unsafe { vm.as_ref() }, frame, args, results, sink),
            None => self.call_through_core(frame, args, results, sink),
        }
    }

    /// Calls the function in its VM, which is entered on this thread.
    fn call_entered(
        &self,
        vm: &VmData,
        frame: &Frame<'_>,
        args: &dyn Args,
        results: c_int,
        sink: &mut dyn Sink,
    ) -> Result<(), InteropError> {
        // SAFETY: the VM is entered, and waits for the Rust code which called this. The key is only removed after `self` is dropped
        let mut call =
            || unsafe { lua_call_kept(vm.state(), self.key, frame, args, results, sink) };
        match (frame.world(), &self.attachment) {
            // called by another script
            (Ok(world), Some(attachment)) if !is_current(world, attachment) => {
                with_attachment(world, attachment, || vm.run_as(Some(attachment), call))
            }
            _ => call(),
        }
    }

    /// Enters the script of the function through core, and calls it there.
    fn call_through_core(
        &self,
        frame: &Frame<'_>,
        args: &dyn Args,
        results: c_int,
        sink: &mut dyn Sink,
    ) -> Result<(), InteropError> {
        let gone = || InteropError::str("the script of this function isn't loaded");
        let world = frame.world()?;
        let attachment = self.attachment.as_ref().ok_or_else(gone)?;
        if !world.is_exclusive() {
            return Err(InteropError::string(format!(
                "cannot call a function of the script {attachment} from a script system running in parallel with other \
                systems, as another system might be running that script at the same time. \
                Use `queue_script_callback` instead, or make the system exclusive."
            )));
        }
        let context = self
            .vm
            .contexts()
            .and_then(|contexts| contexts.read().get_if_resident(attachment))
            .and_then(|context| context.as_loaded().cloned())
            .ok_or_else(gone)?;
        LuaScriptingPlugin::run_in_context(
            attachment,
            &CallbackLabel::from("a stored function"),
            &context,
            world.clone(),
            |vm, world_id| {
                // the script can have been loaded again, in a new VM
                if !self.is_from(vm.shared()) {
                    return Err(gone());
                }
                pre_handle(attachment, vm, world_id)?;
                vm.enter(Some(attachment), |vm, frame| {
                    self.call_entered(vm, frame, args, results, sink)
                })?
            },
        )
        .map_err(attach_traceback)
    }
}

/// Whether `attachment` is the script which is running.
fn is_current(world: &WorldGuard, attachment: &ScriptAttachment) -> bool {
    world
        .get_cached_registry::<CurrentScriptAttachment>()
        .is_some_and(|current| current.0.as_ref() == Some(attachment))
}

impl Callable for LuaFunction {
    fn call(
        &self,
        frame: &Frame<'_>,
        args: &dyn Args,
        sink: &mut dyn Sink,
    ) -> Result<(), InteropError> {
        self.call_for(frame, args, LUA_MULTRET, sink)
    }

    fn as_any(&self) -> Option<&dyn Any> {
        Some(self)
    }
}

impl Drop for LuaFunction {
    fn drop(&mut self) {
        self.vm.release(self.key);
    }
}

/// A function of the schema which gets the type it was found on first: `Vec3.new{..}` calls `new(Vec3, {..})`.
pub(crate) struct BoundFunction {
    function: Arc<dyn Callable>,
    bound: Bound,
}

impl BoundFunction {
    pub(crate) fn new(function: Arc<dyn Callable>, bound: Bound) -> Self {
        Self { function, bound }
    }
}

impl Callable for BoundFunction {
    fn call(
        &self,
        frame: &Frame<'_>,
        args: &dyn Args,
        sink: &mut dyn Sink,
    ) -> Result<(), InteropError> {
        call_bound(&*self.function, frame, self.bound, args, sink)
    }
}

/// `register_callback`, the builtin languages implement themselves, so it isn't part of the schema.
pub(crate) fn register_callback(
    ctxt: FunctionCallContext,
    callback: String,
    function: Arc<dyn Callable>,
) -> Result<(), InteropError> {
    let world = ctxt.world()?;
    let attachment = world.current_attachment().0.ok_or_else(|| {
        InteropError::str("Cannot register callback, missing script attachment context.")
    })?;
    let key = (attachment.clone(), callback);
    let run = move |args: &dyn Args, vm: &mut LuaVM, world_id: WorldId, result: &mut dyn Sink| {
        pre_handle(&attachment, vm, world_id)?;
        vm.enter(Some(&attachment), |_, frame| {
            match LuaFunction::of(&*function) {
                // only its first result, like a callback found by its name
                Some(function) => function.call_for(frame, args, 1, result),
                None => function.call(frame, args, result),
            }
        })?
    };
    world.with_resource(|callbacks: &ScriptCallbacks<LuaScriptingPlugin>| {
        callbacks.callbacks.write().insert(key, Arc::new(run));
    })
}
