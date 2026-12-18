//! BMS native reflection paths

use std::{borrow::Cow, fmt::Display};

use bevy_mod_scripting_asset::Language;
use bevy_mod_scripting_derive::DebugWithTypeInfo;
use bevy_mod_scripting_display::{
    DebugWithTypeInfo, DebugWithTypeInfoBuilder, DisplayWithTypeInfo,
};
use bevy_mod_scripting_world::WorldGuard;
use bevy_reflect::{
    PartialReflect, ReflectMut, ReflectRef, TypeInfo, TypeRegistry,
    enums::{VariantInfo, VariantType},
};

use crate::{ScriptValue, convert};

/// A key referencing into a `Reflect` supporting trait object.
#[derive(DebugWithTypeInfo)]
#[debug_with_type_info(bms_display_path = "bevy_mod_scripting_display")]
pub enum ReferencePart {
    /// A string labelled reference
    StringAccess(Cow<'static, str>),
    /// An integer labelled reference, always 0-based, see [`ReferencePart::new_from_script_val`]
    IntegerAccess(i64),
    /// A key to a map or set,
    MapAccess(Box<dyn PartialReflect>),
}

impl Clone for ReferencePart {
    #[allow(
        clippy::expect_used,
        reason = "`Clone` is infallible, and map keys which can neither be cloned nor converted to a dynamic value cannot be used for access anyway"
    )]
    fn clone(&self) -> Self {
        match self {
            Self::StringAccess(arg0) => Self::StringAccess(arg0.clone()),
            Self::IntegerAccess(arg0) => Self::IntegerAccess(*arg0),
            Self::MapAccess(arg0) => Self::MapAccess(match arg0.reflect_clone() {
                Ok(c) => c,
                Err(_) => arg0.to_dynamic().expect("map key must be cloneable"), // this is okay, because we need to call FromReflect on the map side anyway
            }),
        }
    }
}

impl PartialEq for ReferencePart {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::StringAccess(l0), Self::StringAccess(r0)) => l0 == r0,
            (Self::IntegerAccess(l0), Self::IntegerAccess(r0)) => l0 == r0,
            (Self::MapAccess(l0), Self::MapAccess(r0)) => {
                l0.reflect_partial_eq(r0.as_ref()).unwrap_or(false)
            }
            _ => false,
        }
    }
}

#[allow(clippy::result_unit_err, reason = "it works better")]
impl ReferencePart {
    /// Expect this reference to be a string, and return it if it is
    pub fn expect_string(&self) -> Result<&str, ()> {
        match self {
            ReferencePart::StringAccess(cow) => Ok(cow.as_ref()),
            _ => Err(()),
        }
    }

    /// Expect this reference to be an integer, and return it if it is
    pub fn expect_integer(&self) -> Result<i64, ()> {
        match self {
            ReferencePart::IntegerAccess(index) => Ok(*index),
            _ => Err(()),
        }
    }

    /// Casts the keys into a partial reflect value regardless of type of access
    pub fn with_any<O, F: FnOnce(&dyn PartialReflect) -> O>(&self, f: F) -> O {
        match self {
            ReferencePart::StringAccess(cow) => f(cow),
            ReferencePart::IntegerAccess(index) => f(index),
            ReferencePart::MapAccess(partial_reflect) => f(partial_reflect.as_ref()),
        }
    }

    /// Converts a [`ScriptValue`] to a reference part, integers are converted to 0-based indices for one-indexed languages.
    ///
    /// If given a world guard also supports arbitrary references as keys
    pub fn new_from_script_val(
        value: ScriptValue,
        language: Language,
        world: Option<WorldGuard>,
    ) -> Result<Self, ScriptValue> {
        let correction = language.one_indexed() as i64;
        Ok(match value {
            ScriptValue::Integer(v) => Self::IntegerAccess(v.saturating_sub(correction)),
            ScriptValue::Float(v) => Self::IntegerAccess(
                (v.max(i64::MIN as f64).min(i64::MAX as f64).round() as i64)
                    .saturating_sub(correction),
            ),
            ScriptValue::String(cow) => Self::StringAccess(cow),
            ScriptValue::Reference(_ref) => world
                .and_then(|world| Some(Self::MapAccess(_ref.to_owned_value(world).ok()?)))
                .ok_or_else(|| ScriptValue::Reference(_ref))?,
            _ => return Err(value),
        })
    }

    /// Tries to reference into the given root object with the current reference part
    pub fn reflect_element<'a>(
        &self,
        elem: &'a dyn PartialReflect,
        _type_registry: &TypeRegistry,
    ) -> Result<Option<&'a dyn PartialReflect>, ()> {
        Ok(match elem.reflect_ref() {
            ReflectRef::Struct(x) => x.field(self.expect_string()?),
            ReflectRef::TupleStruct(x) => x.field(self.expect_integer()? as usize),
            ReflectRef::Tuple(x) => x.field(self.expect_integer()? as usize),
            ReflectRef::List(x) => x.get(self.expect_integer()? as usize),
            ReflectRef::Array(x) => x.get(self.expect_integer()? as usize),
            ReflectRef::Enum(x) => match x.variant_type() {
                VariantType::Struct => x.field(self.expect_string()?),
                VariantType::Tuple => x.field_at(self.expect_integer()? as usize),
                VariantType::Unit => return Err(()),
            },
            ReflectRef::Map(x) => {
                let id = x.get_represented_map_info().ok_or(())?.key_ty().id();
                self.with_any(|key| {
                    let coerced = convert(key, id).ok_or(())?;
                    Ok(x.get(coerced.as_ref()))
                })?
            }
            ReflectRef::Set(x) => {
                let id = match x.get_represented_type_info().ok_or(())? {
                    TypeInfo::Set(set_info) => set_info.value_ty().id(),
                    _ => unreachable!("impossible"),
                };
                self.with_any(|key| {
                    let coerced = convert(key, id).ok_or(())?;
                    Ok(x.get(coerced.as_ref()))
                })?
            }
            _ => return Err(()),
        })
    }

    /// Tries to reference into the given root object with the current reference part
    pub fn reflect_element_mut<'a>(
        &self,
        elem: &'a mut dyn PartialReflect,
        _type_registry: &TypeRegistry,
    ) -> Result<Option<&'a mut dyn PartialReflect>, ()> {
        Ok(match elem.reflect_mut() {
            ReflectMut::Struct(x) => x.field_mut(self.expect_string()?),
            ReflectMut::TupleStruct(x) => x.field_mut(self.expect_integer()? as usize),
            ReflectMut::Tuple(x) => x.field_mut(self.expect_integer()? as usize),
            ReflectMut::List(x) => x.get_mut(self.expect_integer()? as usize),
            ReflectMut::Array(x) => x.get_mut(self.expect_integer()? as usize),
            ReflectMut::Enum(x) => match x.variant_type() {
                VariantType::Struct => x.field_mut(self.expect_string()?),
                VariantType::Tuple => x.field_at_mut(self.expect_integer()? as usize),
                VariantType::Unit => return Err(()),
            },
            ReflectMut::Map(x) => {
                let id = x.get_represented_map_info().ok_or(())?.key_ty().id();
                self.with_any(|key| {
                    let coerced = convert(key, id).ok_or(())?;
                    Ok(x.get_mut(coerced.as_ref()))
                })?
            }
            // ReflectMut::Set(x) => {} // no get_mut is available
            _ => return Err(()),
        })
    }
}

/// How many steps of a path are kept inline, as indices, see [`ReferencePath`].
const INLINE_STEPS: usize = 4;

/// A [`ReferencePart`] resolved against the type it indexes into: an index instead of a name or key.
///
/// Read through that type's info: a field index (struct, tuple struct, tuple), an element index (list, array), or
/// `variant << 16 | field` (enum). An enum step is only made for a field exactly one variant has, and on another variant
/// it resolves like the [`ReferencePart`] it came from, so it never reads another variant's field.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct Step(u32);

impl Step {
    fn variant_field(variant: usize, field: usize) -> Option<Self> {
        let variant = u32::from(u16::try_from(variant).ok()?);
        let field = u32::from(u16::try_from(field).ok()?);
        Some(Self(variant << 16 | field))
    }

    fn index(self) -> usize {
        self.0 as usize
    }

    fn variant(self) -> usize {
        (self.0 >> 16) as usize
    }

    fn field(self) -> usize {
        (self.0 & 0xFFFF) as usize
    }
}

/// A collection of references into a `Reflect` supporting trait object in series.
///
/// The first steps are kept inline as indices resolved from the type info of the value the path starts from, so
/// building and cloning a path doesn't allocate. A step which can't be resolved from type info alone (map keys,
/// ambiguous enum fields, types without type info) spills, with every step after it, into a list of
/// [`ReferencePart`]s, as do steps past the inline capacity.
#[derive(Clone, Default)]
pub struct ReferencePath {
    /// The type of the value the path starts from, given on creation or by the first push.
    root: Option<&'static TypeInfo>,
    len: u8,
    steps: [Step; INLINE_STEPS],
    #[allow(
        clippy::box_collection,
        reason = "a thin pointer keeps the path small, the spill is rare"
    )]
    spill: Option<Box<Vec<ReferencePart>>>,
}

// every `ScriptValue::Reference` carries a path, keep it small
const _: () = assert!(size_of::<ReferencePath>() <= 40);

impl PartialEq for ReferencePath {
    fn eq(&self, other: &Self) -> bool {
        self.parts().eq(other.parts())
    }
}

impl DebugWithTypeInfo for ReferencePath {
    fn to_string_with_type_info(
        &self,
        f: &mut std::fmt::Formatter<'_>,
        type_info_provider: Option<&WorldGuard>,
    ) -> std::fmt::Result {
        let path: Vec<ReferencePart> = self.parts().map(Cow::into_owned).collect();
        f.debug_struct_with_type_info("ReferencePath", type_info_provider)
            .field("path", &path)
            .finish()
    }
}

/// The type of a field, element or variant field of a value of type `info`, if it has type info.
fn step_type(info: &'static TypeInfo, step: Step) -> Option<&'static TypeInfo> {
    match info {
        TypeInfo::Struct(s) => s.field_at(step.index())?.type_info(),
        TypeInfo::TupleStruct(s) => s.field_at(step.index())?.type_info(),
        TypeInfo::Tuple(s) => s.field_at(step.index())?.type_info(),
        TypeInfo::List(l) => l.item_info(),
        TypeInfo::Array(a) => a.item_info(),
        TypeInfo::Enum(e) => match e.variant_at(step.variant())? {
            VariantInfo::Struct(v) => v.field_at(step.field())?.type_info(),
            VariantInfo::Tuple(v) => v.field_at(step.field())?.type_info(),
            VariantInfo::Unit(_) => None,
        },
        _ => None,
    }
}

/// Resolves `part` against the type it indexes into, `None` if it can't be resolved from type info alone.
fn resolve_step(info: &'static TypeInfo, part: &ReferencePart) -> Option<Step> {
    let index = |i: i64, len: usize| {
        u32::try_from(i)
            .ok()
            .filter(|i| (*i as usize) < len)
            .map(Step)
    };
    match (info, part) {
        (TypeInfo::Struct(s), ReferencePart::StringAccess(name)) => {
            Some(Step(u32::try_from(s.index_of(name)?).ok()?))
        }
        (TypeInfo::TupleStruct(s), ReferencePart::IntegerAccess(i)) => index(*i, s.field_len()),
        (TypeInfo::Tuple(s), ReferencePart::IntegerAccess(i)) => index(*i, s.field_len()),
        (TypeInfo::List(_) | TypeInfo::Array(_), ReferencePart::IntegerAccess(i)) => {
            index(*i, usize::MAX)
        }
        (TypeInfo::Enum(e), part) => {
            // only a field exactly one variant has: a step pinned to that variant reads nothing on the others
            let mut found = None;
            for (variant, info) in e.iter().enumerate() {
                let field = match (info, part) {
                    (VariantInfo::Struct(v), ReferencePart::StringAccess(name)) => v.index_of(name),
                    (VariantInfo::Tuple(v), ReferencePart::IntegerAccess(i)) => {
                        usize::try_from(*i).ok().filter(|i| *i < v.field_len())
                    }
                    _ => None,
                };
                if let Some(field) = field {
                    if found.is_some() {
                        return None;
                    }
                    found = Some(Step::variant_field(variant, field)?);
                }
            }
            found
        }
        _ => None,
    }
}

/// The [`ReferencePart`] a step was resolved from, against the type `info`.
fn step_part(info: Option<&'static TypeInfo>, step: Step) -> ReferencePart {
    let name = |name: &'static str| ReferencePart::StringAccess(Cow::Borrowed(name));
    match info {
        Some(TypeInfo::Struct(s)) => s
            .field_at(step.index())
            .map(|f| name(f.name()))
            .unwrap_or(ReferencePart::IntegerAccess(step.0 as i64)),
        Some(TypeInfo::Enum(e)) => match e.variant_at(step.variant()) {
            Some(VariantInfo::Struct(v)) => v
                .field_at(step.field())
                .map(|f| name(f.name()))
                .unwrap_or(ReferencePart::IntegerAccess(step.field() as i64)),
            _ => ReferencePart::IntegerAccess(step.field() as i64),
        },
        _ => ReferencePart::IntegerAccess(step.0 as i64),
    }
}

/// Reads the element at `step` of `elem`, which has the type `info` if it's a concrete value of it. Anything else (a
/// dynamic value, another enum variant) reads like the [`ReferencePart`] the step came from.
fn step_into<'a>(
    elem: &'a dyn PartialReflect,
    info: Option<&'static TypeInfo>,
    step: Step,
    type_registry: &TypeRegistry,
) -> Result<Option<&'a dyn PartialReflect>, ()> {
    if info.is_some_and(|info| is_concrete(elem, info)) {
        match elem.reflect_ref() {
            ReflectRef::Struct(x) => return Ok(x.field_at(step.index())),
            ReflectRef::TupleStruct(x) => return Ok(x.field(step.index())),
            ReflectRef::Tuple(x) => return Ok(x.field(step.index())),
            ReflectRef::List(x) => return Ok(x.get(step.index())),
            ReflectRef::Array(x) => return Ok(x.get(step.index())),
            ReflectRef::Enum(x) if x.variant_index() == step.variant() => {
                return Ok(x.field_at(step.field()));
            }
            _ => {}
        }
    }
    step_part(info, step).reflect_element(elem, type_registry)
}

/// [`step_into`], mutably.
fn step_into_mut<'a>(
    elem: &'a mut dyn PartialReflect,
    info: Option<&'static TypeInfo>,
    step: Step,
    type_registry: &TypeRegistry,
) -> Result<Option<&'a mut dyn PartialReflect>, ()> {
    if info.is_some_and(|info| is_concrete(elem, info)) {
        // the shape (and variant) is checked before borrowing mutably, so the fallback can still use `elem`
        let fast = match elem.reflect_ref() {
            ReflectRef::Struct(_)
            | ReflectRef::TupleStruct(_)
            | ReflectRef::Tuple(_)
            | ReflectRef::List(_)
            | ReflectRef::Array(_) => true,
            ReflectRef::Enum(x) => x.variant_index() == step.variant(),
            _ => false,
        };
        if fast {
            return Ok(match elem.reflect_mut() {
                ReflectMut::Struct(x) => x.field_at_mut(step.index()),
                ReflectMut::TupleStruct(x) => x.field_mut(step.index()),
                ReflectMut::Tuple(x) => x.field_mut(step.index()),
                ReflectMut::List(x) => x.get_mut(step.index()),
                ReflectMut::Array(x) => x.get_mut(step.index()),
                ReflectMut::Enum(x) => x.field_at_mut(step.field()),
                // the shape was checked above
                _ => None,
            });
        }
    }
    step_part(info, step).reflect_element_mut(elem, type_registry)
}

/// Whether `elem` is a concrete value of the type `info`, whose fields are laid out as its type info says.
fn is_concrete(elem: &dyn PartialReflect, info: &'static TypeInfo) -> bool {
    !elem.is_dynamic()
        && elem
            .get_represented_type_info()
            .is_some_and(|actual| actual.type_id() == info.type_id())
}

impl ReferencePath {
    /// The parts of the path, in order.
    pub fn parts(&self) -> impl Iterator<Item = Cow<'_, ReferencePart>> + '_ {
        let mut info = self.root;
        self.steps[..self.len as usize]
            .iter()
            .map(move |step| {
                let part = step_part(info, *step);
                info = info.and_then(|i| step_type(i, *step));
                Cow::Owned(part)
            })
            .chain(self.spill().iter().map(Cow::Borrowed))
    }

    /// An empty path into a value of type `root`, which makes the first push skip the type registry lookup.
    pub fn rooted(root: Option<&'static TypeInfo>) -> Self {
        Self {
            root,
            ..Default::default()
        }
    }

    /// The type at the end of the path, from type info alone, if every step is a struct or tuple struct field: `Some(None)`
    /// if a step is anything else, `None` if that's unknown without walking the parts (spilled steps, or no root type).
    pub(crate) fn field_tail(&self) -> Option<Option<&'static TypeInfo>> {
        if self.spill.is_some() {
            return None;
        }
        let mut info = self.root?;
        for step in &self.steps[..self.len as usize] {
            let next = match info {
                TypeInfo::Struct(_) | TypeInfo::TupleStruct(_) => step_type(info, *step),
                _ => None,
            };
            match next {
                Some(next) => info = next,
                None => return Some(None),
            }
        }
        Some(Some(info))
    }

    /// The parts after the inline steps.
    fn spill(&self) -> &[ReferencePart] {
        self.spill.as_deref().map_or(&[], Vec::as_slice)
    }

    /// The type info at the end of the inline steps.
    fn inline_tail(&self) -> Option<&'static TypeInfo> {
        self.steps[..self.len as usize]
            .iter()
            .try_fold(self.root?, |info, step| step_type(info, *step))
    }
}

impl Display for ReferencePart {
    /// Displays the part as it appears in a path: `.field`, `[index]` (0-based) or `[key]`
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReferencePart::StringAccess(cow) => write!(f, ".{cow}"),
            ReferencePart::IntegerAccess(int) => write!(f, "[{int}]"),
            ReferencePart::MapAccess(key) => {
                f.write_str("[")?;
                // string keys without debug quotes
                if let Some(s) = key.try_downcast_ref::<String>() {
                    f.write_str(s)?;
                } else if let Some(s) = key.try_downcast_ref::<Cow<'static, str>>() {
                    f.write_str(s)?;
                } else if let Some(s) = key.try_downcast_ref::<&'static str>() {
                    f.write_str(s)?;
                } else {
                    key.debug(f)?;
                }
                f.write_str("]")
            }
        }
    }
}

impl Display for ReferencePath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.parts().try_for_each(|p| p.fmt(f))
    }
}

impl DisplayWithTypeInfo for ReferencePath {
    fn display_with_type_info(
        &self,
        f: &mut std::fmt::Formatter<'_>,
        _type_info_provider: Option<&WorldGuard>,
    ) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

impl ReferencePath {
    /// Traverses the reference path from the given root object.
    pub fn reflect_element<'a>(
        &self,
        val: &'a dyn PartialReflect,
        type_registry: &TypeRegistry,
    ) -> Result<Option<&'a dyn PartialReflect>, ReferencePathError> {
        let mut current_root: &'a dyn PartialReflect = val;
        let mut info = self.root;
        for (i, step) in self.steps[..self.len as usize].iter().enumerate() {
            current_root = match step_into(current_root, info, *step, type_registry) {
                Ok(None) => return Ok(None),
                Ok(Some(v)) => v,
                Err(_) => {
                    return Err(ReferencePathError {
                        prior_reflected_element: current_root.get_represented_type_info(),
                        path: self.clone(),
                        index: i,
                    });
                }
            };
            info = info.and_then(|info| step_type(info, *step));
        }
        for (i, p) in self.spill().iter().enumerate() {
            let i = i + self.len as usize;
            current_root = match p.reflect_element(current_root, type_registry) {
                Ok(None) => return Ok(None),
                Ok(Some(v)) => v,
                Err(_) => {
                    return Err(ReferencePathError {
                        prior_reflected_element: current_root.get_represented_type_info(),
                        path: self.clone(),
                        index: i,
                    });
                }
            };
        }
        Ok(Some(current_root))
    }

    /// Traverses the reference path from the given root object.
    pub fn reflect_element_mut<'a>(
        &self,
        val: &'a mut dyn PartialReflect,
        type_registry: &TypeRegistry,
    ) -> Result<Option<&'a mut dyn PartialReflect>, ReferencePathError> {
        let mut current_root: &'a mut dyn PartialReflect = val;
        let mut info = self.root;
        for (i, step) in self.steps[..self.len as usize].iter().enumerate() {
            let previous_type_info = current_root.get_represented_type_info();
            current_root = match step_into_mut(current_root, info, *step, type_registry) {
                Ok(None) => return Ok(None),
                Ok(Some(v)) => v,
                Err(_) => {
                    return Err(ReferencePathError {
                        prior_reflected_element: previous_type_info,
                        path: self.clone(),
                        index: i,
                    });
                }
            };
            info = info.and_then(|info| step_type(info, *step));
        }
        for (i, p) in self.spill().iter().enumerate() {
            let i = i + self.len as usize;
            let previous_type_info = current_root.get_represented_type_info();
            current_root = match p.reflect_element_mut(current_root, type_registry) {
                Ok(None) => return Ok(None),
                Ok(Some(v)) => v,
                Err(_) => {
                    return Err(ReferencePathError {
                        prior_reflected_element: previous_type_info,
                        path: self.clone(),
                        index: i,
                    });
                }
            };
        }
        Ok(Some(current_root))
    }

    /// Returns true if the underlying path has no elements
    pub fn is_empty(&self) -> bool {
        self.len == 0 && self.spill.is_none()
    }

    /// Pushes a new reference at the end of the current reflection path.
    ///
    /// `root` gives the type info of the value the path starts from, it's only called on the first push.
    pub fn push(&mut self, part: ReferencePart, root: impl FnOnce() -> Option<&'static TypeInfo>) {
        if self.spill.is_none() && (self.len as usize) < INLINE_STEPS {
            let info = if self.len == 0 {
                if self.root.is_none() {
                    self.root = root();
                }
                self.root
            } else {
                self.inline_tail()
            };
            if let Some(step) = info.and_then(|info| resolve_step(info, &part)) {
                self.steps[self.len as usize] = step;
                self.len += 1;
                return;
            }
        }
        self.spill.get_or_insert_default().push(part)
    }

    /// Pushes new references at the end of the current reflection path, see [`Self::push`].
    pub fn extend(
        &mut self,
        parts: impl Iterator<Item = ReferencePart>,
        root: impl FnOnce() -> Option<&'static TypeInfo>,
    ) {
        let mut root = Some(root);
        for part in parts {
            self.push(part, || root.take().and_then(|root| root()));
        }
    }
}

/// Errors to do with custom BMS reference path resolution.
pub struct ReferencePathError {
    prior_reflected_element: Option<&'static TypeInfo>,
    path: ReferencePath,
    index: usize,
}

impl Display for ReferencePathError {
    /// e.g.
    /// ```text
    /// Cannot access field `x` on opaque type `u8`, at:
    ///   [1][1][0].x
    ///            ^^
    /// ```
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let parts: Vec<_> = self.path.parts().collect();
        let Some(part) = parts.get(self.index).map(AsRef::as_ref) else {
            return write!(f, "Cannot reflect into path: `{}`", self.path);
        };
        match part {
            ReferencePart::StringAccess(s) => write!(f, "Cannot access field `{s}`")?,
            ReferencePart::IntegerAccess(i) => write!(f, "Cannot access index `{i}` (0-based)")?,
            ReferencePart::MapAccess(_) => write!(f, "Cannot access key `{part}`")?,
        }
        let kind = match self.prior_reflected_element {
            Some(TypeInfo::Struct(_)) => "struct",
            Some(TypeInfo::TupleStruct(_)) => "tuple struct",
            Some(TypeInfo::Tuple(_)) => "tuple",
            Some(TypeInfo::List(_)) => "list",
            Some(TypeInfo::Array(_)) => "array",
            Some(TypeInfo::Map(_)) => "map",
            Some(TypeInfo::Set(_)) => "set",
            Some(TypeInfo::Enum(_)) => "enum",
            Some(TypeInfo::Opaque(_)) => "opaque type",
            None => "value of unknown type",
        };
        f.write_str(" on ")?;
        f.write_str(kind)?;
        if let Some(info) = self.prior_reflected_element {
            write!(f, " `{}`", info.type_path_table().path())?;
        }

        // the path with the failing part underlined
        let before: String = parts[..self.index]
            .iter()
            .map(ToString::to_string)
            .collect();
        let failed = part.to_string();
        let after: String = parts[self.index + 1..]
            .iter()
            .map(ToString::to_string)
            .collect();
        write!(
            f,
            ", at:\n  {before}{failed}{after}\n  {}{}",
            " ".repeat(before.chars().count()),
            "^".repeat(failed.chars().count().max(1)),
        )
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn script_indices_are_corrected_once_per_part() {
        let registry = TypeRegistry::default();
        let mut value: Vec<Vec<Option<u8>>> = vec![vec![], vec![Some(1), Some(2)]];
        let script_index = |i: i64, language: Language| match ReferencePart::new_from_script_val(
            ScriptValue::Integer(i),
            language,
            None,
        ) {
            Ok(part) => part,
            Err(_) => panic!("integer key not converted"),
        };
        // indexed from Lua, then further from a 0-indexed language, then into `Some` by the host
        // all steps inline, the last one pinned to the `Some` variant
        let root = || Some(<Vec<Vec<Option<u8>>> as bevy_reflect::Typed>::type_info());
        let mut path = ReferencePath::default();
        path.push(script_index(2, Language::Lua), root);
        path.push(script_index(1, Language::Rune), root);
        path.push(ReferencePart::IntegerAccess(0), root);
        assert_eq!((path.len, path.spill().len()), (3, 0));

        let Ok(Some(v)) = path.reflect_element(&value, &registry) else {
            panic!("element not found")
        };
        assert_eq!(v.try_downcast_ref::<u8>(), Some(&2));
        // displayed as the host index
        assert_eq!(path.to_string(), "[1][1][0]");

        let Ok(Some(v)) = path.reflect_element_mut(&mut value, &registry) else {
            panic!("element not found")
        };
        *v.try_downcast_mut::<u8>().unwrap() = 5;
        assert_eq!(value[1][1], Some(5));

        // the correction saturates instead of overflowing
        assert!(script_index(i64::MIN, Language::Lua) == ReferencePart::IntegerAccess(i64::MIN));

        // errors show the whole path and underline the failing part, string keys without quotes
        path.push(ReferencePart::StringAccess("x".into()), root);
        path.push(ReferencePart::MapAccess(Box::new("k".to_owned())), root);
        let Err(err) = path.reflect_element(&value, &registry) else {
            panic!("string key into u8 resolved")
        };
        assert_eq!(
            err.to_string(),
            "Cannot access field `x` on opaque type `u8`, at:\n  [1][1][0].x[k]\n           ^^"
        );
    }
}
