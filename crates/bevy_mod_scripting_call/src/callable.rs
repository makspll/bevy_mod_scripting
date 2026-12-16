//! Functions callable by scripts.

use crate::{Args, CallError, Sink};
use bevy_mod_scripting_schema::Schema;
use bevy_mod_scripting_world::WorldGuard;

/// What a call is given besides its arguments. Only functions asking for it
/// touch it.
#[derive(Clone, Default)]
pub struct Frame<'w> {
    /// The world, if the caller has access to it
    pub world: Option<WorldGuard<'w>>,
    /// The schema references are walked with, the one their places were built with
    pub schema: Option<&'w Schema>,
}

impl<'w> Frame<'w> {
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
}
