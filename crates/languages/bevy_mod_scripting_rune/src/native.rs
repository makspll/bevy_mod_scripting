//! Calls between Rune and BMS over the call protocol: the frame calls run in, and Rune values lent to calls as their
//! arguments, see [`RuneArgs`].
#![allow(unsafe_code)]

use bevy_mod_scripting_asset::Language;
use bevy_mod_scripting_bindings::{
    Arg, ArgVisitor, Args, Frame, InteropError, ScriptSchema, WorldExtensions,
};
use bevy_mod_scripting_world::ThreadWorldContainer;
use rune::runtime::Value;

use crate::value::with_value;

/// Runs `f` with a frame of the world of the running script, and the schema it was frozen with: no world outside of a
/// script's callback, no schema before the freeze (the functions needing them fail).
///
/// Inside [`in_callback`] that's the frame it built, otherwise one built now.
pub(crate) fn with_frame<O>(
    f: impl FnOnce(&Frame<'_>, Option<&ScriptSchema>) -> Result<O, InteropError>,
) -> Result<O, InteropError> {
    let current = CURRENT_FRAME.get();
    if current.is_null() {
        return build_frame(f);
    }
    // SAFETY: set by `in_callback` to a `CallbackFrame` on its stack, which outlives the callback, and reset before
    // `in_callback` returns or unwinds
    let current = unsafe { &*current.cast::<CallbackFrame<'_>>() };
    f(current.frame, current.script_schema)
}

thread_local! {
    /// The [`CallbackFrame`] of the innermost [`in_callback`] running on this thread, or null.
    static CURRENT_FRAME: std::cell::Cell<*const ()> = const { std::cell::Cell::new(std::ptr::null()) };
}

/// What [`with_frame`] hands out inside [`in_callback`].
struct CallbackFrame<'a> {
    frame: &'a Frame<'a>,
    script_schema: Option<&'a ScriptSchema>,
}

/// Resets [`CURRENT_FRAME`] to the outer callback's on drop, unwinding included.
struct RestoreFrame(*const ());

impl Drop for RestoreFrame {
    fn drop(&mut self) {
        CURRENT_FRAME.set(self.0);
    }
}

/// Runs `f`, a call into Rune (a callback, a script's `main`), with a frame built once for every BMS function Rune
/// calls meanwhile, instead of one per call. The world and schema can't change during the callback: they're the
/// thread's.
pub fn in_callback<O>(f: impl FnOnce() -> Result<O, InteropError>) -> Result<O, InteropError> {
    build_frame(|frame, script_schema| {
        let current = CallbackFrame {
            frame,
            script_schema,
        };
        let _restore = RestoreFrame(CURRENT_FRAME.replace((&raw const current).cast()));
        f()
    })
}

/// Builds the frame [`with_frame`] gives, from the thread's world.
fn build_frame<O>(
    f: impl FnOnce(&Frame<'_>, Option<&ScriptSchema>) -> Result<O, InteropError>,
) -> Result<O, InteropError> {
    let Ok(context) = ThreadWorldContainer::try_get_context() else {
        return f(&Frame::default().with_language(Language::Rune), None);
    };
    let world = context.world;
    match world.script_schema() {
        Ok(script_schema) => {
            let frame = script_schema.frame(world.clone(), Language::Rune)?;
            f(&frame, Some(&script_schema))
        }
        // SAFETY: no schema
        Err(_) => f(
            &unsafe { Frame::new(Some(world.clone()), None) }.with_language(Language::Rune),
            None,
        ),
    }
}

/// The schema, or an error saying it isn't frozen yet.
pub(crate) fn schema_of(
    script_schema: Option<&ScriptSchema>,
) -> Result<&ScriptSchema, InteropError> {
    script_schema.ok_or(InteropError::str("the script functions aren't frozen yet"))
}

/// The arguments of a call from Rune: the values as they are on Rune's stack, after `first` if given (the receiver of
/// a bound method, the type of `Vec3.new`).
pub(crate) struct RuneArgs<'a> {
    pub(crate) first: Option<Arg<'a>>,
    pub(crate) values: &'a [Value],
}

impl<'a> RuneArgs<'a> {
    /// The values, after `first` if given.
    pub(crate) fn new(first: Option<Arg<'a>>, values: &'a [Value]) -> Self {
        Self { first, values }
    }
}

impl Args for RuneArgs<'_> {
    fn len(&self) -> usize {
        self.values.len() + self.first.is_some() as usize
    }

    fn with_arg(&self, index: usize, visit: &mut ArgVisitor<'_>) -> Result<(), InteropError> {
        let index = match (self.first, index) {
            (Some(first), 0) => return visit(first),
            (Some(_), index) => index - 1,
            (None, index) => index,
        };
        match self.values.get(index) {
            Some(value) => with_value(value, visit),
            None => Err(InteropError::ArgumentCount {
                expected: index + 1,
                received: self.len(),
            }),
        }
    }
}
