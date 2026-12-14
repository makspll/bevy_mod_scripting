//! Dense handles, used in place of `TypeId`s, names and functions on the hot path: comparing or indexing with them
//! needs no hashing.

/// A type known to the [`Schema`](crate::Schema), the index of its [`TypeTable`](crate::TypeTable).
///
/// Script-declared types have one too, but no `TypeId`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TypeIndex(pub u32);

/// An interned name (a field, method or type name), see [`SymbolInterner`](crate::SymbolInterner).
///
/// Languages map their own interned strings to symbols once, so member lookups never hash a string.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Symbol(pub u32);

/// A registered script function. The functions themselves live in `bevy_mod_scripting_bindings`, tables only refer to
/// them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FunctionId(pub u32);
