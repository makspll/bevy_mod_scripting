//! Functions callable by scripts.

use crate::{Args, CallError, Reprs, Sink};
use std::any::Any;
use bevy_mod_scripting_asset::Language;
use bevy_mod_scripting_schema::Schema;
use bevy_mod_scripting_world::WorldGuard;

/// What a call is given besides its arguments. Only functions asking for it touch it. The default has neither world
/// nor schema, and an unknown language.
#[derive(Clone, Default)]
pub struct Frame<'w> {
    world: Option<WorldGuard<'w>>,
    schema: Option<&'w Schema>,
    reprs: Option<&'w Reprs>,
    language: Language,
}

impl<'w> Frame<'w> {
    /// A frame with the world, if the caller has access to it, and the schema.
    ///
    /// # Safety
    /// `schema` was built from `world`: its component ids are `world`'s. Which schema functions, references and
    /// [`crate::Reprs`] were resolved against is checked when they're used ([`CallError::OtherSchema`]).
    pub unsafe fn new(world: Option<WorldGuard<'w>>, schema: Option<&'w Schema>) -> Self {
        Self {
            world,
            schema,
            reprs: None,
            language: Language::Unknown,
        }
    }

    /// The frame, called from `language`, set by the language's glue.
    pub fn with_language(mut self, language: Language) -> Self {
        self.language = language;
        self
    }

    /// The language calling.
    pub fn language(&self) -> &Language {
        &self.language
    }

    /// Whether the caller counts from 1 (Lua): indices it passes are converted to Rust's 0-based ones, and back.
    pub fn one_indexed(&self) -> bool {
        self.language.one_indexed()
    }

    /// The frame, with the reprs functions convert values with (built for its schema: checked when used).
    pub fn with_reprs(mut self, reprs: &'w Reprs) -> Self {
        self.reprs = Some(reprs);
        self
    }

    /// The reprs, or [`CallError::NoSchema`].
    pub fn reprs(&self) -> Result<&'w Reprs, CallError> {
        self.reprs.ok_or(CallError::NoSchema)
    }

    /// The world, or [`CallError::NoWorld`].
    pub fn world(&self) -> Result<&WorldGuard<'w>, CallError> {
        self.world.as_ref().ok_or(CallError::NoWorld)
    }

    /// The schema, or [`CallError::NoSchema`].
    pub fn schema(&self) -> Result<&'w Schema, CallError> {
        self.schema.ok_or(CallError::NoSchema)
    }
}

/// A function scripts can call. State a function keeps between calls (an iterator's position) sits behind a lock it
/// owns.
pub trait Callable: Send + Sync + 'static {
    /// Calls the function with `args`, writing the result into `sink`.
    fn call(
        &self,
        frame: &Frame<'_>,
        args: &dyn Args,
        sink: &mut dyn Sink,
    ) -> Result<(), CallError>;

    /// Resolves what the function needs from the schema (the types of its references), once, when the registry is
    /// frozen. Calls before it fail with [`CallError::Unresolved`], if the function needs anything.
    fn resolve(&self, schema: &Schema) -> Result<(), CallError> {
        let _ = schema;
        Ok(())
    }

    /// The function as [`Any`], for a language to recognise its own functions coming back (a Lua function handed back
    /// to Lua as itself). `None` by default.
    fn as_any(&self) -> Option<&dyn Any> {
        None
    }
}
