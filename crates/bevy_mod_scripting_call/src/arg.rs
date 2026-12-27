//! Arguments, borrowed from the language's own values for the duration of a call.

use crate::{Callable, Frame, InteropError, Sink};
use bevy_mod_scripting_reference::ReflectBase;
use bevy_mod_scripting_schema::{Place, TypeIndex};
use std::{fmt, sync::Arc};

/// One argument. Composite values are views: reading them asks the language, nothing is copied up front.
#[derive(Clone, Copy)]
pub enum Arg<'a> {
    /// No value (`nil`)
    Unit,
    /// A boolean
    Bool(bool),
    /// An integer
    Integer(i64),
    /// A float
    Float(f64),
    /// A string, borrowed from the language
    Str(&'a str),
    /// A value in the world: what it is rooted in and the path from there
    Reference(ReferenceArg<'a>),
    /// A type itself, to reach its static members
    Type(TypeIndex),
    /// A variant of an enum (`Shape.Rect`): the enum and the variant's index
    Variant(TypeIndex, u32),
    /// A table: a sequence, a map, or both. The target type decides how to read it.
    Table(&'a dyn ArgTable),
    /// A function
    Function(&'a dyn ArgFunction),
}

impl Arg<'_> {
    /// What kind of argument this is, for errors.
    pub fn kind(&self) -> ArgKind {
        match self {
            Arg::Unit => ArgKind::Unit,
            Arg::Bool(_) => ArgKind::Bool,
            Arg::Integer(_) => ArgKind::Integer,
            Arg::Float(_) => ArgKind::Float,
            Arg::Str(_) => ArgKind::Str,
            Arg::Reference(_) => ArgKind::Reference,
            Arg::Type(_) => ArgKind::Type,
            Arg::Variant(..) => ArgKind::Variant,
            Arg::Table(_) => ArgKind::Table,
            Arg::Function(_) => ArgKind::Function,
        }
    }
}

impl fmt::Debug for Arg<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Arg::Bool(value) => write!(f, "Bool({value})"),
            Arg::Integer(value) => write!(f, "Integer({value})"),
            Arg::Float(value) => write!(f, "Float({value})"),
            Arg::Str(value) => write!(f, "Str({value:?})"),
            Arg::Type(type_index) => write!(f, "Type({type_index:?})"),
            Arg::Variant(type_index, variant_index) => {
                write!(f, "Variant({type_index:?}, {variant_index})")
            }
            other => write!(f, "{:?}", other.kind()),
        }
    }
}

/// A reference argument: a root and a place starting at its type, which reading the value relies on.
#[derive(Clone, Copy)]
pub struct ReferenceArg<'a> {
    root: &'a ReflectBase,
    place: &'a Place,
}

impl<'a> ReferenceArg<'a> {
    /// A reference to the value `place` reaches from `root`.
    ///
    /// # Safety
    /// `place` starts at the type of the value `root` is rooted in. [`Arg::reference`] builds one safely from a
    /// [`bevy_mod_scripting_reference::ReflectReference`].
    pub unsafe fn new(root: &'a ReflectBase, place: &'a Place) -> Self {
        Self { root, place }
    }

    /// What the value is rooted in: the component, resource, asset or allocation it lives in.
    pub fn root(&self) -> &'a ReflectBase {
        self.root
    }

    /// The path from the root to the value.
    pub fn place(&self) -> &'a Place {
        self.place
    }
}

/// The kinds of [`Arg`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArgKind {
    /// [`Arg::Unit`]
    Unit,
    /// [`Arg::Bool`]
    Bool,
    /// [`Arg::Integer`]
    Integer,
    /// [`Arg::Float`]
    Float,
    /// [`Arg::Str`]
    Str,
    /// [`Arg::Reference`]
    Reference,
    /// [`Arg::Type`]
    Type,
    /// [`Arg::Variant`]
    Variant,
    /// [`Arg::Table`]
    Table,
    /// [`Arg::Function`]
    Function,
}

/// Visits one argument. Views pass values through a callback since a language value can't always be borrowed
/// past the call that reads it (a Lua value lives on the stack).
pub type ArgVisitor<'f> = dyn FnMut(Arg<'_>) -> Result<(), InteropError> + 'f;

/// The arguments of a call, implemented by each language over its own values.
pub trait Args {
    /// The number of arguments.
    fn len(&self) -> usize;
    /// Whether there are no arguments.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Calls `visit` with the argument at `index`, which is below [`Args::len`].
    fn with_arg(&self, index: usize, visit: &mut ArgVisitor<'_>) -> Result<(), InteropError>;
}

impl dyn Args + '_ {
    /// The argument at `index`, converted to `T` with what it resolved from the schema.
    ///
    /// # Safety
    /// As for [`crate::FromArg::from_arg`]: `resolved` came from `T::resolve` against the frame's schema.
    pub unsafe fn get<T: crate::FromArg>(
        &self,
        index: usize,
        resolved: T::Resolved,
        frame: &Frame<'_>,
    ) -> Result<T, InteropError> {
        let mut converted = None;
        self.with_arg(index, &mut |arg| {
            // SAFETY: the caller's guarantee
            converted = Some(unsafe { T::from_arg(arg, resolved, frame) }?);
            Ok(())
        })?;
        converted.ok_or(InteropError::ArgumentCount {
            expected: index + 1,
            received: self.len(),
        })
    }
}

/// Arguments already held as [`Arg`]s, for calls made from Rust.
impl Args for &[Arg<'_>] {
    fn len(&self) -> usize {
        <[Arg<'_>]>::len(self)
    }

    fn with_arg(&self, index: usize, visit: &mut ArgVisitor<'_>) -> Result<(), InteropError> {
        match <[Arg<'_>]>::get(self, index) {
            Some(arg) => visit(*arg),
            None => Err(InteropError::ArgumentCount {
                expected: index + 1,
                received: <[Arg<'_>]>::len(self),
            }),
        }
    }
}

/// A table argument (a Lua table). Sequence positions are 0-based here: the language converts its own indexing.
pub trait ArgTable {
    /// The length of the sequence part (`#t` in Lua).
    fn len(&self) -> usize;
    /// Whether the sequence part is empty.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Calls `visit` with the sequence element at `index`; `false` if there is none.
    fn with_index(&self, index: usize, visit: &mut ArgVisitor<'_>) -> Result<bool, InteropError>;
    /// Calls `visit` with the value under `key`; `false` if there is none.
    fn with_key(&self, key: Arg<'_>, visit: &mut ArgVisitor<'_>) -> Result<bool, InteropError>;
    /// Calls `visit` with every key and value, in no particular order.
    fn for_each(
        &self,
        visit: &mut dyn FnMut(Arg<'_>, Arg<'_>) -> Result<(), InteropError>,
    ) -> Result<(), InteropError>;
}

/// A function argument: callable during the call, retained to keep it past the call.
pub trait ArgFunction {
    /// Calls the function.
    fn call(
        &self,
        frame: &Frame<'_>,
        args: &dyn Args,
        sink: &mut dyn Sink,
    ) -> Result<(), InteropError>;
    /// Keeps the function past the call (for Lua, a registry reference).
    fn retain(&self) -> Arc<dyn Callable>;
}

impl ArgFunction for Arc<dyn Callable> {
    fn call(
        &self,
        frame: &Frame<'_>,
        args: &dyn Args,
        sink: &mut dyn Sink,
    ) -> Result<(), InteropError> {
        Callable::call(&**self, frame, args, sink)
    }

    fn retain(&self) -> Arc<dyn Callable> {
        self.clone()
    }
}
