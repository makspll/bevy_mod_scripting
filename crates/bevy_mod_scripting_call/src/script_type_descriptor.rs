//! How scripts see the types of a function's signature, for documentation (LAD).

use bevy_reflect::TypeInfo;
use std::borrow::Cow;

/// How a type is passed to or from scripts. Built by [`crate::FromArg::script_type`] and
/// [`crate::IntoSink::script_type`].
#[derive(Clone, Debug)]
pub enum ScriptTypeDescriptor {
    /// No value (`nil`)
    Unit,
    /// A number, boolean or string
    Primitive(&'static TypeInfo),
    /// A reference to a value, read in place
    Ref(&'static TypeInfo),
    /// A reference to a value, written in place
    Mut(&'static TypeInfo),
    /// A value, copied out of a reference or allocated for the script
    Val(&'static TypeInfo),
    /// A reference to a value of any type
    Reference,
    /// `nil` or a value
    Option(Box<ScriptTypeDescriptor>),
    /// A sequence
    List(Box<ScriptTypeDescriptor>),
    /// A map, keys then values
    Map(Box<ScriptTypeDescriptor>, Box<ScriptTypeDescriptor>),
    /// A value, or an error raised in the script
    Fallible(Box<ScriptTypeDescriptor>),
    /// Any number of values, the last parameter only
    Rest(Box<ScriptTypeDescriptor>),
    /// A function, signature unknown
    Function,
    /// Several values, returned together (`return a, b` in Lua)
    Tuple(Vec<ScriptTypeDescriptor>),
    /// Any value: kept as it is
    Any,
    /// One of several kinds of value
    Union(Vec<ScriptTypeDescriptor>),
    /// A type, standing for a generic parameter (the first), passed as the second
    TypeOf(&'static TypeInfo, Box<ScriptTypeDescriptor>),
}

/// A parameter of a function, as scripts see it.
#[derive(Clone, Debug)]
pub struct Param {
    /// Its name, if the registration gave one (Rust doesn't expose parameter names)
    pub name: Option<Cow<'static, str>>,
    /// How scripts pass it
    pub script_type: ScriptTypeDescriptor,
}

/// The signature of a function, as scripts see it.
#[derive(Clone, Debug)]
pub struct Signature {
    /// The script-visible parameters, in order (the [`crate::Frame`] isn't one)
    pub params: Vec<Param>,
    /// What it returns
    pub returns: ScriptTypeDescriptor,
    /// The positions of the Rust parameters scripts don't pass (injected ones), from 0
    pub injected: Vec<usize>,
}
