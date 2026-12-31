//! Errors of a call.

use crate::ArgKind;
use bevy_ecs::{component::ComponentId, entity::Entity};
use bevy_mod_scripting_reference::ReferenceError;
use bevy_mod_scripting_world::DynWorldAccessError;
use bevy_reflect::{ApplyError, PartialReflect};
use std::{any::TypeId, borrow::Cow, error::Error, fmt, sync::Arc};

/// Why a call failed. The crate owning the world wraps it in its own error.
#[derive(Debug)]
pub enum InteropError {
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
        error: Box<InteropError>,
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
    /// An entity doesn't exist
    MissingEntity(Entity),
    /// A component or resource isn't in the world
    MissingResource {
        /// Its type
        type_id: TypeId,
        /// Whether the type is registered as a component or resource (only the value is missing)
        registered: bool,
    },
    /// A callback couldn't run right away: its script context is running another callback
    ContextBusy(String),
    /// Why an operation failed, in words
    Message(Cow<'static, str>),
    /// An error, with what was being done when it happened
    WithContext {
        /// What was being done
        context: Cow<'static, str>,
        /// The error
        error: Box<InteropError>,
    },
    /// An error of a function called by a script. Shared, as scripts can keep the errors they catch
    Function(Arc<FunctionError>),
    /// Any other error, from the function or the crates above this one
    Custom(Box<dyn Error + Send + Sync>),
}

/// Where in a script something was called.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocationContext {
    /// The name of the script, the path of its asset if it has one
    pub script_name: Option<String>,
    /// The line, from 1
    pub line: u32,
    /// The column, if the language knows it
    pub col: Option<u32>,
}

impl fmt::Display for LocationContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.script_name {
            Some(name) => write!(f, "{name}:{}", self.line)?,
            None => write!(f, "line {}", self.line)?,
        }
        self.col.map_or(Ok(()), |col| write!(f, ":{col}"))
    }
}

/// Why a function called by a script failed, see [`InteropError::Function`].
#[derive(Debug)]
pub struct FunctionError {
    /// What the script calls the function, if it has a name there
    pub function: Option<String>,
    /// Where the script called it, if the language knows
    pub location: Option<LocationContext>,
    /// The error of the function
    pub error: InteropError,
}

impl fmt::Display for FunctionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(location) = &self.location {
            write!(f, "{location}: ")?;
        }
        if let Some(function) = &self.function {
            write!(f, "{function}: ")?;
        }
        self.error.fmt(f)
    }
}

impl From<bevy_mod_scripting_schema::PlaceError> for InteropError {
    fn from(error: bevy_mod_scripting_schema::PlaceError) -> Self {
        InteropError::Reference(ReferenceError::from(error))
    }
}

impl InteropError {
    /// `received` can't be converted to `T`.
    pub fn mismatch<T>(received: ArgKind) -> Self {
        InteropError::Mismatch {
            expected: std::any::type_name::<T>(),
            received,
        }
    }

    /// An error described by `message`.
    pub fn message(message: impl Into<Cow<'static, str>>) -> Self {
        InteropError::Message(message.into())
    }

    /// Wraps any error.
    pub fn external(error: impl Error + Send + Sync + 'static) -> Self {
        InteropError::Custom(Box::new(error))
    }

    /// Adds what was being done when the error happened.
    pub fn with_context(self, context: impl Into<Cow<'static, str>>) -> Self {
        InteropError::WithContext {
            context: context.into(),
            error: Box::new(self),
        }
    }

    /// Marks a parameter's error as about the argument at `position`, unless it's about the call or frame. Done once
    /// per call, not per parameter, so a union's arm that misses allocates nothing.
    pub(crate) fn at_argument(self, position: usize) -> Self {
        match self {
            InteropError::ArgumentCount { .. }
            | InteropError::Argument { .. }
            | InteropError::NoWorld
            | InteropError::NoSchema => self,
            error => InteropError::Argument {
                position,
                error: Box::new(error),
            },
        }
    }

    /// Wraps a boxed error.
    pub fn external_boxed(error: Box<dyn Error + Send + Sync>) -> Self {
        InteropError::Custom(error)
    }

    /// An error described by a static string.
    pub fn str(reason: &'static str) -> Self {
        InteropError::Message(Cow::Borrowed(reason))
    }

    /// An error described by a string.
    pub fn string(reason: String) -> Self {
        InteropError::Message(Cow::Owned(reason))
    }

    /// A sequence has the wrong length.
    pub fn length_mismatch(expected: usize, received: usize) -> Self {
        Self::string(format!(
            "expected a length of {expected}, received {received}"
        ))
    }

    /// A value couldn't be made from reflection.
    pub fn failed_from_reflect(type_id: Option<TypeId>, reason: impl fmt::Display) -> Self {
        Self::string(format!(
            "could not make {type_id:?} from reflection: {reason}"
        ))
    }

    /// A value is of another type than expected.
    pub fn type_mismatch(expected: TypeId, received: Option<TypeId>) -> Self {
        Self::string(format!("expected {expected:?}, received {received:?}"))
    }

    /// A value is of another type than the one named.
    pub fn string_type_mismatch(expected: String, received: Option<TypeId>) -> Self {
        Self::string(format!("expected {expected}, received {received:?}"))
    }

    /// An internal invariant broke.
    pub fn invariant(reason: impl Into<String>) -> Self {
        Self::string(format!("invariant broken: {}", reason.into()))
    }

    /// A component or resource type isn't registered in the world.
    pub fn unregistered_component_or_resource_type(type_id: TypeId) -> Self {
        InteropError::MissingResource {
            type_id,
            registered: false,
        }
    }

    /// A resource is registered, but not inserted.
    pub fn missing_resource(type_id: TypeId) -> Self {
        InteropError::MissingResource {
            type_id,
            registered: true,
        }
    }

    /// A callback couldn't run right away, see [`InteropError::ContextBusy`].
    pub fn context_busy(reason: String) -> Self {
        InteropError::ContextBusy(reason)
    }

    /// An operation isn't supported on a value.
    pub fn unsupported_operation(
        base: Option<TypeId>,
        value: Option<Box<dyn PartialReflect>>,
        operation: impl fmt::Display,
    ) -> Self {
        Self::string(format!(
            "unsupported operation on {base:?}{}: {operation}",
            value
                .map(|value| format!(" ({value:?})"))
                .unwrap_or_default()
        ))
    }

    /// The type named `type_path` has no type data `type_data`.
    pub fn missing_type_data(type_path: impl fmt::Display, type_data: impl fmt::Display) -> Self {
        Self::string(format!(
            "Missing type data {type_data} for type: {type_path}"
        ))
    }

    /// An entity doesn't exist.
    pub fn missing_entity(entity: Entity) -> Self {
        InteropError::MissingEntity(entity)
    }

    /// Applying a reflected value failed.
    pub fn reflect_apply_error(error: ApplyError) -> Self {
        Self::string(error.to_string())
    }

    /// A schedule doesn't exist.
    pub fn missing_schedule(schedule_name: &str) -> Self {
        Self::string(format!("no schedule named {schedule_name}"))
    }

    /// An index can't be used.
    pub fn invalid_index(index: impl fmt::Debug, reason: impl Into<String>) -> Self {
        Self::string(format!("invalid index {index:?}: {}", reason.into()))
    }

    /// No world was given.
    pub fn missing_world() -> Self {
        InteropError::NoWorld
    }

    /// Whether the error, under any context, is [`InteropError::ContextBusy`].
    pub fn is_context_busy(&self) -> bool {
        match self {
            InteropError::ContextBusy(_) => true,
            InteropError::WithContext { error, .. } => error.is_context_busy(),
            // not for `InteropError::Function`: there a callback did run, and called another one
            _ => false,
        }
    }

    /// Where in a script the function which failed was called. If scripts call each other, the innermost call.
    pub fn location(&self) -> Option<&LocationContext> {
        match self {
            InteropError::Function(error) => error.error.location().or(error.location.as_ref()),
            InteropError::Argument { error, .. } | InteropError::WithContext { error, .. } => {
                error.location()
            }
            _ => None,
        }
    }
}

impl fmt::Display for InteropError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InteropError::ArgumentCount { expected, received } => {
                write!(f, "expected {expected} arguments, received {received}")
            }
            InteropError::Argument { position, error } => write!(f, "argument {position}: {error}"),
            InteropError::Mismatch { expected, received } => {
                write!(f, "expected {expected}, received {received:?}")
            }
            InteropError::MissingElement { index } => write!(f, "no element at index {index}"),
            InteropError::NoWorld => f.write_str("the function needs the world, none was given"),
            InteropError::NoSchema => {
                f.write_str("the function reads references, no schema was given")
            }
            InteropError::Unresolved => {
                f.write_str("the function wasn't resolved against the schema")
            }
            InteropError::OtherSchema => {
                f.write_str("resolved against another schema than the call's")
            }
            InteropError::NoTypeTable(type_name) => write!(f, "{type_name} has no type table"),
            InteropError::Reference(error) => error.fmt(f),
            InteropError::CannotClaim {
                component_id,
                write,
            } => {
                let access = if *write { "write" } else { "read" };
                write!(f, "Cannot claim access to {component_id:?} for {access}")
            }
            InteropError::MissingEntity(entity)
                if *entity == Entity::PLACEHOLDER || entity.index().index() == 0 =>
            {
                write!(
                    f,
                    "Invalid entity: {entity}. Are you trying to use an entity in a callback in which it's unavailable?"
                )
            }
            InteropError::MissingEntity(entity) => write!(f, "Missing or invalid entity: {entity}"),
            InteropError::MissingResource {
                type_id,
                registered: true,
            } => write!(f, "resource {type_id:?} is not inserted"),
            InteropError::MissingResource {
                type_id,
                registered: false,
            } => write!(
                f,
                "{type_id:?} is not registered as a component or resource"
            ),
            InteropError::ContextBusy(message) => write!(f, "script context busy: {message}"),
            InteropError::Message(message) => f.write_str(message),
            InteropError::WithContext { context, error } => write!(f, "{context}: {error}"),
            InteropError::Function(error) => error.fmt(f),
            InteropError::Custom(error) => error.fmt(f),
        }
    }
}

impl From<DynWorldAccessError> for InteropError {
    fn from(error: DynWorldAccessError) -> Self {
        match error {
            DynWorldAccessError::MissingWorld => InteropError::NoWorld,
            error => InteropError::message(format!("{error:?}")),
        }
    }
}

impl From<ReferenceError> for InteropError {
    fn from(error: ReferenceError) -> Self {
        InteropError::Reference(error)
    }
}

impl Error for InteropError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            InteropError::Argument { error, .. } => Some(&**error),
            InteropError::Reference(error) => Some(error),
            InteropError::WithContext { error, .. } => Some(&**error),
            InteropError::Function(error) => Some(&error.error),
            InteropError::Custom(error) => Some(&**error),
            _ => None,
        }
    }
}
