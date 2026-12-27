//! Reflected enums passed by the names of their variants, see [`ByName`].

use std::ops::Deref;

use bevy_mod_scripting_call::{
    Arg, Frame, FromArg, InteropError, IntoSink, ScriptTypeDescriptor, Sink, V,
};
use bevy_mod_scripting_schema::{Member, MemberKey, Schema, TypeIndex};
use bevy_reflect::{
    FromReflect, TypeInfo, Typed,
    enums::{DynamicEnum, DynamicVariant, Enum, VariantInfo},
};

/// A unit variant of the reflected enum `E`, passed by its name as in Rust, i.e. `"FlexStart"` for
/// `JustifyContent::FlexStart`.
///
/// Documented as the names, i.e. `"Row" | "Column"` in Lua, and converts from a name or from a reference to a value of
/// `E`. Variants with fields can't be named.
///
/// ```rust,ignore
/// fn set_direction(mut node: M<Node>, direction: ByName<FlexDirection>) {
///     node.flex_direction = direction.into_inner();
/// }
/// // node:set_direction("ColumnReverse")
/// ```
pub struct ByName<E>(pub E);

impl<E> ByName<E> {
    /// Unwrap the value.
    pub fn into_inner(self) -> E {
        self.0
    }
}

impl<E> Deref for ByName<E> {
    type Target = E;

    fn deref(&self) -> &E {
        &self.0
    }
}

/// The variants of `type_info` which can be named, see [`ByName`].
fn unit_variants(type_info: &'static TypeInfo) -> impl Iterator<Item = &'static VariantInfo> {
    type_info.as_enum().into_iter().flat_map(|info| {
        info.iter()
            .filter(|variant| variant.as_unit_variant().is_ok())
    })
}

/// A string which isn't the name of a unit variant of `of`.
#[derive(Debug)]
struct NotAName {
    name: Box<str>,
    of: &'static TypeInfo,
}

impl std::fmt::Display for NotAName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "`{}` is not a name of `{}`, use one of: ",
            self.name,
            self.of.type_path()
        )?;
        for (index, variant) in unit_variants(self.of).enumerate() {
            if index > 0 {
                f.write_str(", ")?;
            }
            write!(f, "\"{}\"", variant.name())?;
        }
        Ok(())
    }
}

impl std::error::Error for NotAName {}

/// The unit variant of `E` named `name`, looked up as the schema looks up `E.name` in scripts.
fn unit_variant_named<E: Typed>(
    schema: &Schema,
    type_index: TypeIndex,
    name: &str,
) -> Option<&'static VariantInfo> {
    let symbol = schema.symbols().symbol_of(name)?;
    let Some(Member::Variant { variant_index, .. }) = schema
        .type_table(type_index)?
        .member(MemberKey::Name(symbol))
    else {
        return None;
    };
    E::type_info()
        .as_enum()
        .ok()?
        .variant_at(*variant_index as usize)
        .filter(|variant| variant.as_unit_variant().is_ok())
}

impl<E: Enum + FromReflect + Typed> FromArg for ByName<E> {
    /// `E`'s, for names and references to a value of `E`
    type Resolved = TypeIndex;

    unsafe fn resolve(schema: &Schema) -> Result<TypeIndex, InteropError> {
        // SAFETY: the caller's guarantee
        unsafe { <V<E> as FromArg>::resolve(schema) }
    }

    unsafe fn from_arg(
        arg: Arg<'_>,
        type_index: TypeIndex,
        frame: &Frame<'_>,
    ) -> Result<Self, InteropError> {
        let name = match arg {
            Arg::Str(name) => name,
            Arg::Reference(_) => {
                // SAFETY: the caller's guarantee
                return unsafe { <V<E> as FromArg>::from_arg(arg, type_index, frame) }
                    .map(|value| ByName(value.into_inner()));
            }
            arg => return Err(InteropError::mismatch::<E>(arg.kind())),
        };
        let Some(variant) = unit_variant_named::<E>(frame.schema()?, type_index, name) else {
            // listed when shown: a union tries the next kind on this error
            return Err(InteropError::Custom(Box::new(NotAName {
                name: name.into(),
                of: E::type_info(),
            })));
        };
        // reflection builds values from other reflected values only: a unit variant's is just its name
        E::from_reflect(&DynamicEnum::new(variant.name(), DynamicVariant::Unit))
            .map(ByName)
            .ok_or_else(|| {
                InteropError::message(format!(
                    "the `{}` variant of `{}` could not be built",
                    variant.name(),
                    E::type_path()
                ))
            })
    }

    fn script_type() -> ScriptTypeDescriptor {
        names_of(E::type_info(), true)
    }
}

impl<E: Enum + Typed> IntoSink for ByName<E> {
    bevy_mod_scripting_call::nothing_to_resolve!();

    unsafe fn into_sink(
        self,
        _: (),
        sink: &mut dyn Sink,
        _: &Frame<'_>,
    ) -> Result<(), InteropError> {
        sink.str(self.0.variant_name());
        Ok(())
    }

    fn script_type() -> ScriptTypeDescriptor {
        // every variant is written by name, data or not
        names_of(E::type_info(), false)
    }
}

/// The names of the variants of `type_info` (only the unit ones if `unit_only`): one literal or a union of them, the
/// type itself if there are none.
fn names_of(type_info: &'static TypeInfo, unit_only: bool) -> ScriptTypeDescriptor {
    let mut names = type_info
        .as_enum()
        .into_iter()
        .flat_map(|info| info.iter())
        .filter(|variant| !unit_only || variant.as_unit_variant().is_ok())
        .map(|variant| ScriptTypeDescriptor::Literal(variant.name().into()))
        .collect::<Vec<_>>();
    match names.len() {
        0 => ScriptTypeDescriptor::Val(type_info),
        1 => names.remove(0),
        _ => ScriptTypeDescriptor::Union(names),
    }
}
