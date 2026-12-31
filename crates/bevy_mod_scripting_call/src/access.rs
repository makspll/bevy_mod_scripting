//! What a function claims in the world on every call, declared by its parameters when resolved.

use crate::InteropError;
use bevy_ecs::component::ComponentId;
use bevy_mod_scripting_world::{CallScope, WorldAccessRange};

/// The static access of a function: resources it reads or writes on every call (`Injected<R<T>>`,
/// `Injected<M<T>>`), claimed once when the call starts. Access only known per call (references) isn't declared here,
/// it's claimed per argument: such parameters only declare that they need the call's scope.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallAccess {
    reads: Vec<ComponentId>,
    writes: Vec<ComponentId>,
    scoped: bool,
}

impl CallAccess {
    /// Declares that the parameter claims in the call's [`CallScope`] (borrows from the world per argument).
    pub fn scoped(&mut self) {
        self.scoped = true;
    }

    /// Whether the call opens a [`CallScope`]: a parameter borrows from the world. Calls that don't skip it.
    pub fn needs_scope(&self) -> bool {
        self.scoped || !self.reads.is_empty() || !self.writes.is_empty()
    }

    /// Declares a read, failing if another parameter writes it.
    pub fn read(&mut self, component_id: ComponentId) -> Result<(), InteropError> {
        if self.writes.contains(&component_id) {
            return Err(InteropError::CannotClaim {
                component_id,
                write: false,
            });
        }
        self.reads.push(component_id);
        Ok(())
    }

    /// Declares a write, failing if another parameter reads or writes it.
    pub fn write(&mut self, component_id: ComponentId) -> Result<(), InteropError> {
        if self.reads.contains(&component_id) || self.writes.contains(&component_id) {
            return Err(InteropError::CannotClaim {
                component_id,
                write: true,
            });
        }
        self.writes.push(component_id);
        Ok(())
    }

    /// The components and resources read.
    pub fn reads(&self) -> &[ComponentId] {
        &self.reads
    }

    /// The components and resources written.
    pub fn writes(&self) -> &[ComponentId] {
        &self.writes
    }

    /// Claims the access in `scope`, released when it ends.
    pub(crate) fn claim(&self, scope: &CallScope<'_>) -> Result<(), InteropError> {
        let claims = self.reads.iter().map(|id| (*id, false));
        for (component_id, write) in claims.chain(self.writes.iter().map(|id| (*id, true))) {
            let range = WorldAccessRange::ComponentOrResource(component_id);
            let claimed = if write {
                scope.claim_write_access(range)
            } else {
                scope.claim_read_access(range)
            };
            if !claimed {
                return Err(InteropError::CannotClaim {
                    component_id,
                    write,
                });
            }
        }
        Ok(())
    }
}
