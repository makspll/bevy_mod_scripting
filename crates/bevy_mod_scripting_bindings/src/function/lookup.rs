//! What a name is on a value, a type or a variant in a script, the same for every language: `v:length()`,
//! `Vec3.new{..}`, `Option.None`, `Shape.Rect.new{..}`. Resolved when the schema was frozen, so a lookup is a table
//! read. The glue turns the [`ScriptMember`] into its own value (calling [`ScriptMember::Shared`] functions with
//! [`crate::call_bound`]).

use bevy_mod_scripting_call::{Bound, EnumVariant};
use bevy_mod_scripting_schema::{FunctionId, Member, MemberKey, Symbol, TypeIndex};

use crate::ScriptSchema;

/// What a name is looked up on, see [`lookup`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LookupOn {
    /// A value of the type: `v.name`, past its fields
    Value(TypeIndex),
    /// The type itself: `Vec3.name`
    Type(TypeIndex),
    /// A variant: `Shape.Rect.name`
    Variant(EnumVariant),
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
    Variant(EnumVariant),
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
                MemberKey::Name(name) | MemberKey::Static(name) | MemberKey::VariantStatic(name) => {
                    name
                }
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
        (LookupOn::Type(type_index), MemberKey::Static(_), Member::Variant { variant_index, .. }) => {
            Some(ScriptMember::Variant(EnumVariant {
                type_index,
                variant_index: *variant_index,
            }))
        }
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

impl ScriptSchema {
    /// The symbol of `name`, which [`lookup`] takes. `None` if no table has the name, so nothing is found under it.
    pub fn symbol(&self, name: &str) -> Option<Symbol> {
        self.schema.symbols().symbol_of(name)
    }
}
