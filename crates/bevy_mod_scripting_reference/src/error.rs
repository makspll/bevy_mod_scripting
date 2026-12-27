//! Why a reference couldn't be built or read.

use bevy_mod_scripting_schema::{PlaceError, TypeIndex};
use std::fmt;

/// Why a reference couldn't be built or read.
#[derive(Debug)]
pub enum ReferenceError {
    /// The type has no table in the schema
    NoTypeTable(&'static str),
    /// The reference reaches a value of another type than expected
    TypeDiffers {
        /// The type expected
        expected: TypeIndex,
        /// The type the reference reaches
        received: TypeIndex,
    },
    /// The root is accessed in a conflicting way, i.e. passed both as `M` and `R` to one function
    CannotClaim {
        /// Whether write access was claimed
        write: bool,
    },
    /// The component, resource or `Assets` resource isn't registered in the world (for the schema: not reflected as
    /// one)
    Unregistered(&'static str),
    /// The root is gone: a despawned entity, a removed component, resource or asset
    Missing,
    /// The place couldn't be walked
    Place(PlaceError),
    /// The world couldn't be accessed
    World(String),
}

impl ReferenceError {
    pub(crate) fn world(error: impl fmt::Debug) -> Self {
        ReferenceError::World(format!("{error:?}"))
    }
}

impl fmt::Display for ReferenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReferenceError::NoTypeTable(type_name) => write!(f, "{type_name} has no type table"),
            ReferenceError::TypeDiffers { expected, received } => {
                write!(
                    f,
                    "expected a reference to {expected:?}, received one to {received:?}"
                )
            }
            ReferenceError::CannotClaim { write: true } => f.write_str(
                "Cannot claim access to the value: it's already accessed, it can't be written",
            ),
            ReferenceError::CannotClaim { write: false } => f.write_str(
                "Cannot claim access to the value: it's being written, it can't be read",
            ),
            ReferenceError::Unregistered(type_name) => {
                write!(f, "{type_name} isn't registered in the world")
            }
            ReferenceError::Missing => f.write_str("the referenced value no longer exists"),
            ReferenceError::Place(error) => error.fmt(f),
            ReferenceError::World(error) => f.write_str(error),
        }
    }
}

impl std::error::Error for ReferenceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ReferenceError::Place(error) => Some(error),
            _ => None,
        }
    }
}

impl From<PlaceError> for ReferenceError {
    fn from(error: PlaceError) -> Self {
        ReferenceError::Place(error)
    }
}
