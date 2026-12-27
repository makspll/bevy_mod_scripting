//! How scripts see the types of a function's signature, for documentation (LAD).

use bevy_reflect::TypeInfo;
use std::{any::TypeId, borrow::Cow};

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
    /// A function with a known signature, see `FunctionOf`
    FunctionOf {
        /// What it's called with
        params: Vec<ScriptTypeDescriptor>,
        /// What it returns
        returns: Box<ScriptTypeDescriptor>,
    },
    /// Several values, returned together (`return a, b` in Lua)
    Tuple(Vec<ScriptTypeDescriptor>),
    /// Any value: kept as it is
    Any,
    /// One of several kinds of value
    Union(Vec<ScriptTypeDescriptor>),
    /// A type, standing for a generic parameter (the first), passed as the second
    TypeOf(&'static TypeInfo, Box<ScriptTypeDescriptor>),
    /// This exact string, i.e. a variant's name, see `ByName`
    Literal(Cow<'static, str>),
    /// A map of the fields of a type, or of one of its variants, by name: what a constructor takes
    Fields {
        /// The type
        of: &'static TypeInfo,
        /// The variant, for enums
        variant: Option<&'static str>,
    },
    /// Plain data, copied to and from scripts, see `#[derive(ScriptData)]`
    Data(&'static DataInfo),
    /// A value of the type the function is bound to (`MyType.new{}` returns a `MyType`), see [`Self::bind_self`].
    /// Unbound, a [`Self::Reference`]
    BoundValue,
    /// The fields of the type (or variant) the function is bound to, see [`Self::bind_self`]. Unbound, a map
    BoundFields,
    /// A type itself (`Vec3`), to reach its static members
    Type,
    /// A variant of an enum (`Shape.Rect`): of the given enum, or of any
    Variant(Option<&'static TypeInfo>),
    /// A variant of the enum the function is bound to, see [`Self::bind_self`]. Unbound, a [`Self::Variant`] of any
    BoundVariant,
}

impl ScriptTypeDescriptor {
    /// Replaces [`Self::BoundValue`], [`Self::BoundFields`] and [`Self::BoundVariant`] with the type `of` (and its
    /// `variant`) the function is seen on, i.e. the shared `new` as `Transform.new`.
    pub fn bind_self(self, of: &'static TypeInfo, variant: Option<&'static str>) -> Self {
        let bind = |inner: Box<Self>| Box::new(inner.bind_self(of, variant));
        let bind_all = |inner: Vec<Self>| {
            inner
                .into_iter()
                .map(|inner| inner.bind_self(of, variant))
                .collect()
        };
        match self {
            Self::BoundValue => Self::Val(of),
            Self::BoundFields => Self::Fields { of, variant },
            Self::BoundVariant => Self::Variant(Some(of)),
            Self::Option(inner) => Self::Option(bind(inner)),
            Self::List(inner) => Self::List(bind(inner)),
            Self::Fallible(inner) => Self::Fallible(bind(inner)),
            Self::Rest(inner) => Self::Rest(bind(inner)),
            Self::Map(key, value) => Self::Map(bind(key), bind(value)),
            Self::TypeOf(param, erased) => Self::TypeOf(param, bind(erased)),
            Self::Tuple(inner) => Self::Tuple(bind_all(inner)),
            Self::Union(inner) => Self::Union(bind_all(inner)),
            Self::FunctionOf { params, returns } => Self::FunctionOf {
                params: bind_all(params),
                returns: bind(returns),
            },
            other => other,
        }
    }
}

/// A short, Lua-like name: `Vec3`, `number?`, `string[]`, `fun(Entity): boolean`, `"Row" | "Column"`.
impl std::fmt::Display for ScriptTypeDescriptor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let list = |f: &mut std::fmt::Formatter<'_>, items: &[Self], separator: &str| {
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    f.write_str(separator)?;
                }
                write!(f, "{item}")?;
            }
            Ok(())
        };
        match self {
            Self::Unit => f.write_str("nil"),
            Self::Primitive(info) | Self::Ref(info) | Self::Mut(info) | Self::Val(info) => {
                f.write_str(info.type_path_table().short_path())
            }
            Self::TypeOf(info, _) => write!(f, "type<{}>", info.type_path_table().short_path()),
            Self::Reference | Self::BoundValue => f.write_str("Reference"),
            Self::Option(inner) => write!(f, "{inner}?"),
            Self::List(inner) | Self::Rest(inner) => write!(f, "{inner}[]"),
            Self::Map(key, value) => write!(f, "{{{key}: {value}}}"),
            Self::Fallible(inner) => write!(f, "{inner}"),
            Self::Function => f.write_str("function"),
            Self::FunctionOf { params, returns } => {
                f.write_str("fun(")?;
                list(f, params, ", ")?;
                write!(f, "): {returns}")
            }
            Self::Tuple(inner) => list(f, inner, ", "),
            Self::Any => f.write_str("any"),
            Self::Union(inner) => list(f, inner, " | "),
            Self::Literal(value) => write!(f, "\"{value}\""),
            Self::Fields { of, variant } => match variant {
                Some(variant) => {
                    write!(f, "{}.{variant}.Fields", of.type_path_table().short_path())
                }
                None => write!(f, "{}.Fields", of.type_path_table().short_path()),
            },
            Self::Data(info) => f.write_str(info.identifier),
            Self::BoundFields => f.write_str("Fields"),
            Self::Type => f.write_str("type"),
            Self::Variant(Some(of)) => write!(f, "{}.Variant", of.type_path_table().short_path()),
            Self::Variant(None) | Self::BoundVariant => f.write_str("Variant"),
        }
    }
}

/// A plain data type, see `#[derive(ScriptData)]`. Built once per type, in a `static`.
#[derive(Debug)]
pub struct DataInfo {
    /// The type
    pub type_id: fn() -> TypeId,
    /// Its name
    pub identifier: &'static str,
    /// Its full path
    pub path: &'static str,
    /// The namespace it's documented in, its crate by default
    pub namespace: Option<&'static str>,
    /// Its doc comment
    pub docs: Option<&'static str>,
    /// What scripts pass for it
    pub structure: DataStructure,
}

/// What scripts pass for a [`DataInfo`] type.
#[derive(Debug)]
pub enum DataStructure {
    /// A struct: a map of its fields
    Fields(&'static [DataField]),
    /// An enum: a value of one of its variants' types, the first which converts. Functions, called when the type is described
    Union(&'static [fn() -> ScriptTypeDescriptor]),
}

/// A field of a [`DataStructure::Fields`] struct.
#[derive(Debug)]
pub struct DataField {
    /// Its name in the map
    pub name: &'static str,
    /// How it's passed. A function, called when the type is described
    pub script_type: fn() -> ScriptTypeDescriptor,
    /// Whether it can be left out (an `Option`), see [`crate::FromArg::missing`]
    pub has_default: fn() -> bool,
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

impl Signature {
    /// The signature as seen on the type `of` (and its `variant`), see [`ScriptTypeDescriptor::bind_self`].
    pub fn bind_self(mut self, of: &'static TypeInfo, variant: Option<&'static str>) -> Self {
        for param in &mut self.params {
            param.script_type =
                std::mem::replace(&mut param.script_type, ScriptTypeDescriptor::Unit)
                    .bind_self(of, variant);
        }
        self.returns = self.returns.bind_self(of, variant);
        self
    }
}
