//! [`ScriptValue`]: a script value kept past a call (callback arguments, event payloads, captured results), one more
//! implementation of the call protocol:
//!
//! ```text
//! script → Rust:  Arg      → ScriptValue::from_arg   (fn log(values: Rest<ScriptValue>))
//! Rust → script:  ScriptValue::with_arg → Arg      (ScriptValueArgs, a stored payload lent out)
//! capture:        Sink for ScriptValue             (a function's result, kept)
//! return:         IntoSink for ScriptValue         (a kept value, written into the language)
//! ```

use bevy_mod_scripting_call::{
    Arg, ArgTable, ArgVisitor, Args, Callable, Frame, FromArg, InteropError, IntoSink, ListSink,
    MapSink, ScriptTypeDescriptor, Sink, SinkFill,
};
use bevy_mod_scripting_reference::ReflectReference;
use bevy_mod_scripting_schema::TypeIndex;
use bevy_reflect::Reflect;
use std::{borrow::Cow, fmt, sync::Arc};

/// A script value, owned.
///
/// References, types and functions are the schema's: lend them only to frames carrying the schema they came from (a
/// reference walked with another schema fails with `OtherSchema`).
#[derive(Clone, Default, Reflect)]
#[reflect(opaque)]
pub enum ScriptValue {
    /// No value (`nil`)
    #[default]
    Unit,
    /// A boolean
    Bool(bool),
    /// An integer
    Integer(i64),
    /// A float
    Float(f64),
    /// A string
    String(Cow<'static, str>),
    /// A sequence
    List(Vec<ScriptValue>),
    /// Several values, returned together (`return a, b` in Lua): a Rust tuple
    Tuple(Vec<ScriptValue>),
    /// Entries with keys of any kind (`Entity`s, integers), in insertion order
    Map(Vec<(ScriptValue, ScriptValue)>),
    /// A value in the world
    Reference(ReflectReference),
    /// A type itself, to reach its static members
    Type(TypeIndex),
    /// A variant of an enum (`Shape.Rect`): the enum and the variant's index
    Variant(TypeIndex, u32),
    /// A function
    Function(Arc<dyn Callable>),
}

impl ScriptValue {
    /// Calls `visit` with this value lent out as an [`Arg`]: lists, tuples and maps as tables.
    pub fn with_arg(&self, visit: &mut ArgVisitor<'_>) -> Result<(), InteropError> {
        visit(match self {
            ScriptValue::Unit => Arg::Unit,
            ScriptValue::Bool(value) => Arg::Bool(*value),
            ScriptValue::Integer(value) => Arg::Integer(*value),
            ScriptValue::Float(value) => Arg::Float(*value),
            ScriptValue::String(value) => Arg::Str(value),
            ScriptValue::List(_) | ScriptValue::Tuple(_) | ScriptValue::Map(_) => Arg::Table(self),
            ScriptValue::Reference(reference) => Arg::reference(reference),
            ScriptValue::Type(type_index) => Arg::Type(*type_index),
            ScriptValue::Variant(type_index, variant_index) => {
                Arg::Variant(*type_index, *variant_index)
            }
            ScriptValue::Function(function) => Arg::Function(function),
        })
    }

    /// Whether this is the map key `key`: scalars and strings compare by value, nothing else matches.
    fn is_key(&self, key: Arg<'_>) -> bool {
        match (self, key) {
            (ScriptValue::Bool(value), Arg::Bool(key)) => *value == key,
            (ScriptValue::Integer(value), Arg::Integer(key)) => *value == key,
            (ScriptValue::Float(value), Arg::Float(key)) => *value == key,
            (ScriptValue::String(value), Arg::Str(key)) => value == key,
            (ScriptValue::Type(value), Arg::Type(key)) => *value == key,
            (ScriptValue::Variant(value, variant), Arg::Variant(key, key_variant)) => {
                (*value, *variant) == (key, key_variant)
            }
            _ => false,
        }
    }
}

impl fmt::Debug for ScriptValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScriptValue::Unit => write!(f, "Unit"),
            ScriptValue::Bool(value) => write!(f, "Bool({value})"),
            ScriptValue::Integer(value) => write!(f, "Integer({value})"),
            ScriptValue::Float(value) => write!(f, "Float({value})"),
            ScriptValue::String(value) => write!(f, "String({value:?})"),
            ScriptValue::List(values) => f.debug_tuple("List").field(values).finish(),
            ScriptValue::Tuple(values) => f.debug_tuple("Tuple").field(values).finish(),
            ScriptValue::Map(entries) => f.debug_tuple("Map").field(entries).finish(),
            ScriptValue::Reference(reference) => {
                f.debug_tuple("Reference").field(reference.place()).finish()
            }
            ScriptValue::Type(type_index) => write!(f, "Type({type_index:?})"),
            ScriptValue::Variant(type_index, variant_index) => {
                write!(f, "Variant({type_index:?}, {variant_index})")
            }
            ScriptValue::Function(_) => write!(f, "Function"),
        }
    }
}

/// A list, tuple or map lent out as a table; other values are empty tables. List and tuple positions are the keys
/// [`ArgTable::for_each`] gives, 0-based like [`ArgTable::with_index`].
impl ArgTable for ScriptValue {
    fn len(&self) -> usize {
        match self {
            ScriptValue::List(values) | ScriptValue::Tuple(values) => values.len(),
            _ => 0,
        }
    }

    fn with_index(&self, index: usize, visit: &mut ArgVisitor<'_>) -> Result<bool, InteropError> {
        let (ScriptValue::List(values) | ScriptValue::Tuple(values)) = self else {
            return Ok(false);
        };
        let Some(value) = values.get(index) else {
            return Ok(false);
        };
        value.with_arg(visit).map(|()| true)
    }

    fn with_key(&self, key: Arg<'_>, visit: &mut ArgVisitor<'_>) -> Result<bool, InteropError> {
        match self {
            ScriptValue::Map(entries) => {
                match entries.iter().find(|(entry_key, _)| entry_key.is_key(key)) {
                    Some((_, value)) => value.with_arg(visit).map(|()| true),
                    None => Ok(false),
                }
            }
            ScriptValue::List(_) | ScriptValue::Tuple(_) => match key {
                Arg::Integer(index) => match usize::try_from(index) {
                    Ok(index) => self.with_index(index, visit),
                    Err(_) => Ok(false),
                },
                _ => Ok(false),
            },
            _ => Ok(false),
        }
    }

    fn for_each(
        &self,
        visit: &mut dyn FnMut(Arg<'_>, Arg<'_>) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        match self {
            ScriptValue::Map(entries) => entries.iter().try_for_each(|(key, value)| {
                key.with_arg(&mut |key| value.with_arg(&mut |value| visit(key, value)))
            }),
            ScriptValue::List(values) | ScriptValue::Tuple(values) => {
                values.iter().enumerate().try_for_each(|(index, value)| {
                    let index = i64::try_from(index)
                        .map_err(|error| InteropError::Custom(Box::new(error)))?;
                    value.with_arg(&mut |value| visit(Arg::Integer(index), value))
                })
            }
            _ => Ok(()),
        }
    }
}

/// Kept values lent out as the arguments of a call (a script callback run from Rust).
#[derive(Clone, Copy)]
pub struct ScriptValueArgs<'a>(pub &'a [ScriptValue]);

impl Args for ScriptValueArgs<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn with_arg(&self, index: usize, visit: &mut ArgVisitor<'_>) -> Result<(), InteropError> {
        match self.0.get(index) {
            Some(value) => value.with_arg(visit),
            None => Err(InteropError::ArgumentCount {
                expected: index + 1,
                received: self.0.len(),
            }),
        }
    }
}

/// Any argument, kept as it is: strings copied, references and functions retained. A table with a sequence part is a
/// list (its other keys dropped), any other table a map.
impl FromArg for ScriptValue {
    bevy_mod_scripting_call::nothing_to_resolve!();

    unsafe fn from_arg(arg: Arg<'_>, _: (), frame: &Frame<'_>) -> Result<Self, InteropError> {
        Ok(match arg {
            Arg::Unit => ScriptValue::Unit,
            Arg::Bool(value) => ScriptValue::Bool(value),
            Arg::Integer(value) => ScriptValue::Integer(value),
            Arg::Float(value) => ScriptValue::Float(value),
            Arg::Str(value) => ScriptValue::String(Cow::Owned(value.to_owned())),
            // SAFETY: `ReflectReference` resolves nothing
            Arg::Reference(_) => {
                ScriptValue::Reference(unsafe { ReflectReference::from_arg(arg, (), frame) }?)
            }
            Arg::Type(type_index) => ScriptValue::Type(type_index),
            Arg::Variant(type_index, variant_index) => {
                ScriptValue::Variant(type_index, variant_index)
            }
            Arg::Function(function) => ScriptValue::Function(function.retain()),
            Arg::Table(table) if !table.is_empty() => {
                let mut values = Vec::with_capacity(table.len());
                for index in 0..table.len() {
                    let found = table.with_index(index, &mut |arg| {
                        // SAFETY: `ScriptValue` resolves nothing
                        values.push(unsafe { Self::from_arg(arg, (), frame) }?);
                        Ok(())
                    })?;
                    if !found {
                        values.push(ScriptValue::Unit);
                    }
                }
                ScriptValue::List(values)
            }
            Arg::Table(table) => {
                let mut entries = Vec::new();
                table.for_each(&mut |key, value| {
                    // SAFETY: `ScriptValue` resolves nothing
                    entries.push(unsafe {
                        (
                            Self::from_arg(key, (), frame)?,
                            Self::from_arg(value, (), frame)?,
                        )
                    });
                    Ok(())
                })?;
                ScriptValue::Map(entries)
            }
        })
    }

    fn missing() -> Option<Self> {
        Some(ScriptValue::Unit)
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Any
    }
}

impl ScriptValue {
    /// Writes this value into `sink`.
    pub fn write(self, sink: &mut dyn Sink) -> Result<(), InteropError> {
        match self {
            ScriptValue::Unit => sink.unit(),
            ScriptValue::Bool(value) => sink.bool(value),
            ScriptValue::Integer(value) => sink.integer(value),
            ScriptValue::Float(value) => sink.float(value),
            ScriptValue::String(value) => sink.str(&value),
            ScriptValue::List(values) => {
                return sink.list(values.len(), &mut write_elements(values));
            }
            ScriptValue::Tuple(values) => {
                return sink.multiple(values.len(), &mut write_elements(values));
            }
            ScriptValue::Map(entries) => {
                let size_hint = entries.len();
                let mut entries = entries.into_iter();
                return sink.map(size_hint, &mut |map| {
                    for (key, value) in entries.by_ref() {
                        let (mut key, mut value) = (Some(key), Some(value));
                        map.insert(&mut |sink| write_once(&mut key, sink), &mut |sink| {
                            write_once(&mut value, sink)
                        })?;
                    }
                    Ok(())
                });
            }
            ScriptValue::Reference(reference) => sink.reference(reference),
            ScriptValue::Type(type_index) => sink.type_index(type_index),
            ScriptValue::Variant(type_index, variant_index) => {
                sink.variant(type_index, variant_index)
            }
            ScriptValue::Function(function) => sink.function(function),
        }
        Ok(())
    }
}

/// The fill of a list or tuple of `values`.
fn write_elements(
    values: Vec<ScriptValue>,
) -> impl FnMut(&mut dyn ListSink) -> Result<(), InteropError> {
    let mut values = values.into_iter();
    move |list| {
        for value in values.by_ref() {
            let mut value = Some(value);
            list.push(&mut |sink| write_once(&mut value, sink))?;
        }
        Ok(())
    }
}

/// Writes `value` the first time it's called, for the `FnMut` fills of lists and maps.
fn write_once(value: &mut Option<ScriptValue>, sink: &mut dyn Sink) -> Result<(), InteropError> {
    value.take().map_or(Ok(()), |value| value.write(sink))
}

/// A kept value, written into the language.
impl IntoSink for ScriptValue {
    bevy_mod_scripting_call::nothing_to_resolve!();

    unsafe fn into_sink(
        self,
        _: (),
        sink: &mut dyn Sink,
        _: &Frame<'_>,
    ) -> Result<(), InteropError> {
        self.write(sink)
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Any
    }
}

/// Captures what is written: a function's result, kept.
impl Sink for ScriptValue {
    fn unit(&mut self) {
        *self = ScriptValue::Unit;
    }

    fn bool(&mut self, value: bool) {
        *self = ScriptValue::Bool(value);
    }

    fn integer(&mut self, value: i64) {
        *self = ScriptValue::Integer(value);
    }

    fn float(&mut self, value: f64) {
        *self = ScriptValue::Float(value);
    }

    fn str(&mut self, value: &str) {
        *self = ScriptValue::String(Cow::Owned(value.to_owned()));
    }

    fn reference(&mut self, reference: ReflectReference) {
        *self = ScriptValue::Reference(reference);
    }

    fn type_index(&mut self, type_index: TypeIndex) {
        *self = ScriptValue::Type(type_index);
    }

    fn variant(&mut self, type_index: TypeIndex, variant_index: u32) {
        *self = ScriptValue::Variant(type_index, variant_index);
    }

    fn function(&mut self, function: Arc<dyn Callable>) {
        *self = ScriptValue::Function(function);
    }

    fn list(
        &mut self,
        size_hint: usize,
        fill: &mut dyn FnMut(&mut dyn ListSink) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        let mut elements = Elements(Vec::with_capacity(size_hint));
        fill(&mut elements)?;
        *self = ScriptValue::List(elements.0);
        Ok(())
    }

    fn map(
        &mut self,
        size_hint: usize,
        fill: &mut dyn FnMut(&mut dyn MapSink) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        let mut entries = Entries(Vec::with_capacity(size_hint));
        fill(&mut entries)?;
        *self = ScriptValue::Map(entries.0);
        Ok(())
    }

    fn multiple(
        &mut self,
        size_hint: usize,
        fill: &mut dyn FnMut(&mut dyn ListSink) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        let mut elements = Elements(Vec::with_capacity(size_hint));
        fill(&mut elements)?;
        *self = ScriptValue::Tuple(elements.0);
        Ok(())
    }
}

/// The elements of a list or tuple being captured.
struct Elements(Vec<ScriptValue>);

impl ListSink for Elements {
    fn push(&mut self, element: &mut SinkFill<'_>) -> Result<(), InteropError> {
        let mut value = ScriptValue::Unit;
        element(&mut value)?;
        self.0.push(value);
        Ok(())
    }
}

/// The entries of a map being captured.
struct Entries(Vec<(ScriptValue, ScriptValue)>);

impl MapSink for Entries {
    fn insert(
        &mut self,
        key: &mut SinkFill<'_>,
        value: &mut SinkFill<'_>,
    ) -> Result<(), InteropError> {
        let (mut captured_key, mut captured_value) = (ScriptValue::Unit, ScriptValue::Unit);
        key(&mut captured_key)?;
        value(&mut captured_value)?;
        self.0.push((captured_key, captured_value));
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use bevy_mod_scripting_call::{IntoCallable, Rest};
    use bevy_mod_scripting_schema::Schema;
    use std::collections::HashMap;

    fn call(function: Arc<dyn Callable>, args: &[ScriptValue]) -> ScriptValue {
        function.resolve(&Schema::default()).unwrap();
        let mut result = ScriptValue::Unit;
        function
            .call(&Frame::default(), &ScriptValueArgs(args), &mut result)
            .unwrap();
        result
    }

    #[test]
    fn values_round_trip_through_calls() {
        // kept values lent out to typed parameters (non-string keys, lists), a tuple captured as several values
        let sum = |levels: HashMap<i64, f32>, weights: Vec<f32>| {
            (levels.values().sum::<f32>(), weights.len() as i64)
        };
        let levels = ScriptValue::Map(vec![
            (ScriptValue::Integer(3), ScriptValue::Float(1.5)),
            (ScriptValue::Integer(4), ScriptValue::Float(2.0)),
        ]);
        let weights = ScriptValue::List(vec![ScriptValue::Float(1.0), ScriptValue::Integer(2)]);
        let summed = call(sum.into_callable(), &[levels, weights]);
        assert!(
            matches!(&summed, ScriptValue::Tuple(values) if matches!(values[..], [ScriptValue::Float(3.5), ScriptValue::Integer(2)])),
            "{summed:?}"
        );

        // any values kept as they are, and written back out
        let echo = |values: Rest<ScriptValue>| values.0;
        let nested = ScriptValue::List(vec![
            ScriptValue::String("a".into()),
            ScriptValue::Map(vec![(ScriptValue::Bool(true), ScriptValue::Unit)]),
        ]);
        let function = ScriptValue::Function(sum.into_callable());
        let args = [nested, ScriptValue::Type(TypeIndex(7)), function];
        let echoed = call(echo.into_callable(), &args);
        assert_eq!(
            format!("{echoed:?}"),
            format!("{:?}", ScriptValue::List(args.to_vec()))
        );
        let (ScriptValue::List(echoed), ScriptValue::Function(sent)) = (&echoed, &args[2]) else {
            unreachable!()
        };
        assert!(matches!(&echoed[2], ScriptValue::Function(kept) if Arc::ptr_eq(kept, sent)));
    }
}
