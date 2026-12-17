//! Errors of a call.

use crate::ArgKind;
use bevy_ecs::component::ComponentId;
use bevy_mod_scripting_reference::ReferenceError;
use std::{error::Error, fmt};

/// Why a call failed. The crate owning the world wraps it in its own error.
#[derive(Debug)]
pub enum CallError {
    /// A required argument is missing
    ArgumentCount {
        /// Arguments the function needs
        expected: usize,
        /// Arguments it was given
        received: usize,
    },
    /// An argument couldn't be converted
    Argument {
        /// Its position, from 0
        position: usize,
        /// Why
        error: Box<CallError>,
    },
    /// A value isn't of the kind the target type needs
    Mismatch {
        /// The target type
        expected: &'static str,
        /// What was given
        received: ArgKind,
    },
    /// A sequence has no element at an index below its length
    MissingElement {
        /// The index, from 0
        index: usize,
    },
    /// The function needs the world, the call wasn't given one
    NoWorld,
    /// The function reads references, the call wasn't given the schema to walk them
    NoSchema,
    /// The function was called before being resolved against the schema (see [`crate::Callable::resolve`])
    Unresolved,
    /// The function (or the [`crate::Reprs`]) was resolved against another schema than the frame's
    OtherSchema,
    /// A type in the function's signature has no table in the schema
    NoTypeTable(&'static str),
    /// A reference couldn't be read
    Reference(ReferenceError),
    /// A resource the function declares is accessed in a conflicting way: by another of its parameters (when
    /// resolved), or by an outer call or the system (when called)
    CannotClaim {
        /// The resource
        component_id: ComponentId,
        /// Whether write access was claimed
        write: bool,
    },
    /// Any other error, from the function or the crates above this one
    Custom(Box<dyn Error + Send + Sync>),
}

impl CallError {
    /// `received` can't be converted to `T`.
    pub fn mismatch<T>(received: ArgKind) -> Self {
        CallError::Mismatch {
            expected: std::any::type_name::<T>(),
            received,
        }
    }
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CallError::ArgumentCount { expected, received } => {
                write!(f, "expected {expected} arguments, received {received}")
            }
            CallError::Argument { position, error } => write!(f, "argument {position}: {error}"),
            CallError::Mismatch { expected, received } => {
                write!(f, "expected {expected}, received {received:?}")
            }
            CallError::MissingElement { index } => write!(f, "no element at index {index}"),
            CallError::NoWorld => f.write_str("the function needs the world, none was given"),
            CallError::NoSchema => {
                f.write_str("the function reads references, no schema was given")
            }
            CallError::Unresolved => f.write_str("the function wasn't resolved against the schema"),
            CallError::OtherSchema => {
                f.write_str("resolved against another schema than the call's")
            }
            CallError::NoTypeTable(type_name) => write!(f, "{type_name} has no type table"),
            CallError::Reference(error) => error.fmt(f),
            CallError::CannotClaim {
                component_id,
                write,
            } => {
                let access = if *write { "write" } else { "read" };
                write!(f, "can't claim {access} access to {component_id:?}")
            }
            CallError::Custom(error) => error.fmt(f),
        }
    }
}

impl From<ReferenceError> for CallError {
    fn from(error: ReferenceError) -> Self {
        CallError::Reference(error)
    }
}

impl Error for CallError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            CallError::Argument { error, .. } => Some(&**error),
            CallError::Reference(error) => Some(error),
            CallError::Custom(error) => Some(&**error),
            _ => None,
        }
    }
}
