//! What a name is on a value, a type or a variant in a script, the same for every language: `v:length()`,
//! `Vec3.new{..}`, `Option.None`, `Shape.Rect.new{..}`. Resolved when the schema was frozen, so a lookup is a table
//! read. The glue turns the [`ScriptMember`] into its own value (calling [`ScriptMember::Shared`] functions with
//! [`crate::call_bound`]).

use std::sync::Arc;

use bevy_mod_scripting_call::{Arg, Bound, EnumVariantRef, Frame, InteropError};
use bevy_mod_scripting_reference::ReflectReference;
use bevy_mod_scripting_schema::{
    ElementKey, FunctionId, Member, MemberKey, Symbol, TypeIndex, TypeTable,
};

use crate::ScriptSchema;

/// What a name is looked up on, see [`lookup`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LookupOn {
    /// A value of the type: `v.name`, past its fields
    Value(TypeIndex),
    /// The type itself: `Vec3.name`
    Type(TypeIndex),
    /// A variant: `Shape.Rect.name`
    Variant(EnumVariantRef),
}

/// What a name is in a script, see [`lookup`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScriptMember {
    /// A function, called as it is: `Vec3.splat(1)`, `v:length()`
    Function(FunctionId),
    /// A function of a group, called with `bound` as its first argument: `Vec3.new{ x = 1 }` is `new(Vec3, { x = 1 })`
    Shared {
        /// The function
        function: FunctionId,
        /// What it's bound to
        bound: Bound,
    },
    /// A variant of an enum: `Option.None`
    Variant(EnumVariantRef),
}

/// What `name` is on `on`:
/// - on a value: its type's methods, its own then its groups' (fields are the glue's, before this)
/// - on a type: its own functions and variants, then its groups' functions bound to it
/// - on a variant: its enum's variant groups' functions bound to it
pub fn lookup(script_schema: &ScriptSchema, on: LookupOn, name: Symbol) -> Option<ScriptMember> {
    let (type_index, key) = match on {
        LookupOn::Value(type_index) => (type_index, MemberKey::Name(name)),
        LookupOn::Type(type_index) => (type_index, MemberKey::Static(name)),
        LookupOn::Variant(variant) => (variant.type_index, MemberKey::VariantStatic(name)),
    };
    let member = script_schema.schema.type_table(type_index)?.member(key)?;
    script_member(on, key, member)
}

/// Every name [`lookup`] finds on `on`, with what it is, in no particular order. For tooling, i.e. listing what a
/// script can call on a value or a type.
pub fn members_on(
    script_schema: &ScriptSchema,
    on: LookupOn,
) -> impl Iterator<Item = (Symbol, ScriptMember)> + '_ {
    let type_index = match on {
        LookupOn::Value(type_index) | LookupOn::Type(type_index) => type_index,
        LookupOn::Variant(variant) => variant.type_index,
    };
    script_schema
        .schema
        .type_table(type_index)
        .into_iter()
        .flat_map(|table| table.members.iter())
        .filter_map(move |(key, member)| {
            let name = match *key {
                MemberKey::Name(name)
                | MemberKey::Static(name)
                | MemberKey::VariantStatic(name) => name,
                _ => return None,
            };
            Some((name, script_member(on, *key, member)?))
        })
}

/// What `member`, under `key`, is to a script looking it up on `on`: `None` if `key` isn't what `on` reads, or the
/// member isn't something scripts look up (a field).
fn script_member(on: LookupOn, key: MemberKey, member: &Member) -> Option<ScriptMember> {
    match (on, key, member) {
        (LookupOn::Value(_), MemberKey::Name(_), Member::Method(function))
        | (LookupOn::Type(_), MemberKey::Static(_), Member::Method(function)) => {
            Some(ScriptMember::Function(*function))
        }
        (
            LookupOn::Type(type_index),
            MemberKey::Static(_),
            Member::Variant { variant_index, .. },
        ) => Some(ScriptMember::Variant(EnumVariantRef {
            type_index,
            variant_index: *variant_index,
        })),
        (LookupOn::Type(type_index), MemberKey::Static(_), Member::Shared(function)) => {
            Some(ScriptMember::Shared {
                function: *function,
                bound: Bound::Type(type_index),
            })
        }
        (LookupOn::Variant(variant), MemberKey::VariantStatic(_), Member::Shared(function)) => {
            Some(ScriptMember::Shared {
                function: *function,
                bound: Bound::Variant(variant),
            })
        }
        _ => None,
    }
}

/// What indexing a value found, see [`index`].
pub enum Indexed {
    /// A method of the value's type, which the language calls on the value: `v:length()`
    Function(FunctionId),
    /// A field or an element of the value, read with [`crate::Reprs::get`], written with [`crate::Reprs::set`]
    Value(ReflectReference),
}

/// Indexes `reference` with `key` (`v.x`, `v[1]`, `m["k"]`), the same for every language:
/// - a name is a member of the value's type: a method, else a field or variant, else a key of a map
/// - an integer is a field of a tuple, else a position in a list (counted from 1 if the frame's language does), else
///   a key of a map
/// - anything else is a key of a map
pub fn index(
    frame: &Frame<'_>,
    reference: &ReflectReference,
    key: Arg<'_>,
) -> Result<Indexed, InteropError> {
    let schema = frame.schema()?;
    let table = schema
        .type_table(reference.place().end_type())
        .ok_or(InteropError::NoTypeTable("an indexed value"))?;
    let member_key = match key {
        Arg::Str(name) => schema.symbols().symbol_of(name).map(MemberKey::Name),
        Arg::Integer(position) => position
            .checked_sub(frame.one_indexed() as i64)
            .and_then(|index| u32::try_from(index).ok())
            .map(MemberKey::Index),
        _ => None,
    };
    let mut reached = reference.clone();
    match member_key.and_then(|member_key| Some((member_key, table.member(member_key)?))) {
        Some((_, Member::Method(function))) => return Ok(Indexed::Function(*function)),
        Some((member_key, _)) => reached.field(schema, member_key)?,
        None => reached.element(schema, element_key(frame, table, key)?)?,
    }
    Ok(Indexed::Value(reached))
}

/// `key` as a key of the elements of `table`'s type: a position in a list or array, a value of a map's key type.
fn element_key(
    frame: &Frame<'_>,
    table: &TypeTable,
    key: Arg<'_>,
) -> Result<ElementKey, InteropError> {
    let Some(Member::Element(access)) = table.member(MemberKey::Element) else {
        return Err(InteropError::string(format!("no member {key:?}")));
    };
    let Some(key_type) = access.key_type else {
        return position(frame, key).map(ElementKey::Position);
    };
    let key = frame.reprs()?.boxed(frame, key_type, key)?;
    Ok(ElementKey::Key(Arc::from(key)))
}

/// `key` as a 0-based position in a list or array, counted from 1 if the frame's language does.
pub(crate) fn position(frame: &Frame<'_>, key: Arg<'_>) -> Result<usize, InteropError> {
    let position = match key {
        Arg::Integer(position) => position,
        Arg::Float(position) if position.fract() == 0.0 => position as i64,
        _ => return Err(InteropError::mismatch::<usize>(key.kind())),
    };
    let first = frame.one_indexed() as i64;
    position
        .checked_sub(first)
        .and_then(|position| usize::try_from(position).ok())
        .ok_or_else(|| InteropError::invalid_index(position, format!("positions start at {first}")))
}

impl ScriptSchema {
    /// The symbol of `name`, which [`lookup`] takes. `None` if no table has the name, so nothing is found under it.
    pub fn symbol(&self, name: &str) -> Option<Symbol> {
        self.schema.symbols().symbol_of(name)
    }
}
