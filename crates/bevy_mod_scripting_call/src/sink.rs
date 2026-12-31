//! Where results go, written straight into the language's own values.

use crate::{ArgTable, Callable, InteropError};
use bevy_mod_scripting_reference::ReflectReference;
use bevy_mod_scripting_schema::TypeIndex;
use std::sync::Arc;

/// Writes one value into a [`Sink`].
pub type SinkFill<'f> = dyn FnMut(&mut dyn Sink) -> Result<(), InteropError> + 'f;

/// Takes one value, implemented by each language.
///
/// Scalars can't fail: the language makes room for the result before the call. Lists and maps can, since nested
/// values need more room.
pub trait Sink {
    /// No value (`nil`).
    fn unit(&mut self);
    /// A boolean.
    fn bool(&mut self, value: bool);
    /// An integer.
    fn integer(&mut self, value: i64);
    /// A float.
    fn float(&mut self, value: f64);
    /// A string, copied by the language.
    fn str(&mut self, value: &str);
    /// A value in the world. The language keeps the reference, and passes it back with [`crate::Arg::reference`].
    fn reference(&mut self, reference: ReflectReference);
    /// A type itself.
    fn type_index(&mut self, type_index: TypeIndex);
    /// A variant of an enum: the enum and the variant's index.
    fn variant(&mut self, type_index: TypeIndex, variant_index: u32);
    /// A function.
    fn function(&mut self, function: Arc<dyn Callable>);
    /// A list, filled by `fill`. `size_hint` is the expected length, `fill` may push more or fewer.
    fn list(
        &mut self,
        size_hint: usize,
        fill: &mut dyn FnMut(&mut dyn ListSink) -> Result<(), InteropError>,
    ) -> Result<(), InteropError>;
    /// A map, filled by `fill`. `size_hint` is the expected number of entries.
    fn map(
        &mut self,
        size_hint: usize,
        fill: &mut dyn FnMut(&mut dyn MapSink) -> Result<(), InteropError>,
    ) -> Result<(), InteropError>;
    /// A table of a language which doesn't tell lists from maps (Lua). Languages which do decide once they have read every entry:
    /// it is a list if its keys are `first`, `first + 1`, .. without gaps, in any order.
    fn table(&mut self, table: &dyn ArgTable, first: i64) -> Result<(), InteropError> {
        let _ = first;
        self.map(0, &mut |map| table.write_entries(map))
    }
    /// Several values, a Rust tuple (`return a, b` in Lua), filled by `fill`. A list in languages without multiple
    /// returns.
    fn multiple(
        &mut self,
        size_hint: usize,
        fill: &mut dyn FnMut(&mut dyn ListSink) -> Result<(), InteropError>,
    ) -> Result<(), InteropError> {
        self.list(size_hint, fill)
    }
}

/// The list being filled by [`Sink::list`].
pub trait ListSink {
    /// Appends the element written by `element`.
    fn push(&mut self, element: &mut SinkFill<'_>) -> Result<(), InteropError>;
}

/// The map being filled by [`Sink::map`].
pub trait MapSink {
    /// Inserts the entry written by `key` and `value`.
    fn insert(
        &mut self,
        key: &mut SinkFill<'_>,
        value: &mut SinkFill<'_>,
    ) -> Result<(), InteropError>;
}
