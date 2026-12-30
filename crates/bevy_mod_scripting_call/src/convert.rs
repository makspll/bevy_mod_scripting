//! Conversions between Rust types and the protocol. Each conversion also describes how scripts see the type
//! ([`ScriptTypeDescriptor`]), so documentation can't drift from what the conversion does, and what it needs from
//! the schema ([`FromArg::Resolved`]), resolved once when the registry is frozen.

use crate::{
    Arg, ArgTable, Callable, Frame, InteropError, ScriptTypeDescriptor, Sink, list_capacity,
};
use bevy_mod_scripting_schema::Schema;
use bevy_reflect::Typed;
use nonmax::NonMaxU32;
use std::{
    borrow::Cow,
    collections::{HashMap as StdHashMap, HashSet, VecDeque},
    ffi::OsString,
    hash::BuildHasher,
    path::PathBuf,
    sync::Arc,
};

/// A type read from an [`Arg`].
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be read from a script argument",
    note = "`R<T>`/`M<T>` borrow only as a whole parameter, `Option<R<T>>`, a `Union` arm or `Option<Union>`; nested (in `Vec`, `UnionV`, fields...) take `V<T>` (a copy) or `ReflectReference`"
)]
pub trait FromArg: Sized {
    /// What the conversion needs from the schema (a reference's type index), `()` for most types.
    type Resolved: Copy + Send + Sync + 'static;

    /// Resolves [`Self::Resolved`], once, when the registry is frozen.
    ///
    /// # Safety
    /// The result is only used with frames carrying `schema`.
    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, InteropError>;

    /// Reads `arg`.
    ///
    /// # Safety
    /// `resolved` came from [`Self::resolve`] against the frame's schema.
    unsafe fn from_arg(
        arg: Arg<'_>,
        resolved: Self::Resolved,
        frame: &Frame<'_>,
    ) -> Result<Self, InteropError>;

    /// The value of a missing argument or sequence element; `None` if one is required.
    fn missing() -> Option<Self> {
        None
    }

    /// How scripts pass this type.
    fn script_type() -> ScriptTypeDescriptor;

    /// Reads `arg`, resolving against the frame's schema first: for conversions not resolved ahead of time (fields
    /// of data types, what a called function returns).
    fn read(arg: Arg<'_>, frame: &Frame<'_>) -> Result<Self, InteropError> {
        // SAFETY: only used with `frame`
        let resolved = unsafe { Self::resolve(frame.schema()?) }?;
        // SAFETY: resolved against the frame's schema
        unsafe { Self::from_arg(arg, resolved, frame) }
    }
}

/// A type written into a [`Sink`].
pub trait IntoSink {
    /// What the conversion needs from the schema (an allocated value's type index), `()` for most types.
    type Resolved: Copy + Send + Sync + 'static;

    /// Resolves [`Self::Resolved`], once, when the registry is frozen.
    ///
    /// # Safety
    /// The result is only used with frames carrying `schema`.
    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, InteropError>;

    /// Writes `self` into `sink`.
    ///
    /// # Safety
    /// `resolved` came from [`Self::resolve`] against the frame's schema.
    unsafe fn into_sink(
        self,
        resolved: Self::Resolved,
        sink: &mut dyn Sink,
        frame: &Frame<'_>,
    ) -> Result<(), InteropError>;

    /// How scripts receive this type.
    fn script_type() -> ScriptTypeDescriptor;

    /// Writes `self` into `sink`, resolving against the frame's schema first, see [`FromArg::read`].
    fn write(self, sink: &mut dyn Sink, frame: &Frame<'_>) -> Result<(), InteropError>
    where
        Self: Sized,
    {
        // SAFETY: only used with `frame`
        let resolved = unsafe { Self::resolve(frame.schema()?) }?;
        // SAFETY: resolved against the frame's schema
        unsafe { self.into_sink(resolved, sink, frame) }
    }
}

/// `type Resolved = ()` and its `resolve`, in a [`FromArg`] or [`IntoSink`] impl needing nothing from the schema.
#[macro_export]
macro_rules! nothing_to_resolve {
    () => {
        type Resolved = ();

        unsafe fn resolve(_: &$crate::__private::Schema) -> Result<(), $crate::InteropError> {
            Ok(())
        }
    };
}

/// Writes `value` into `sink` the first time it's called, for the `FnMut` fills of lists and maps.
///
/// # Safety
/// As for [`IntoSink::into_sink`].
unsafe fn write_once<T: IntoSink>(
    value: &mut Option<T>,
    resolved: T::Resolved,
    sink: &mut dyn Sink,
    frame: &Frame<'_>,
) -> Result<(), InteropError> {
    match value.take() {
        // SAFETY: the caller's guarantee
        Some(value) => unsafe { value.into_sink(resolved, sink, frame) },
        None => Ok(()),
    }
}

impl FromArg for () {
    nothing_to_resolve!();

    unsafe fn from_arg(arg: Arg<'_>, _: (), _: &Frame<'_>) -> Result<Self, InteropError> {
        match arg {
            Arg::Unit => Ok(()),
            other => Err(InteropError::mismatch::<Self>(other.kind())),
        }
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Unit
    }
}

impl IntoSink for () {
    nothing_to_resolve!();

    unsafe fn into_sink(
        self,
        _: (),
        sink: &mut dyn Sink,
        _: &Frame<'_>,
    ) -> Result<(), InteropError> {
        sink.unit();
        Ok(())
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Unit
    }
}

impl FromArg for bool {
    nothing_to_resolve!();

    unsafe fn from_arg(arg: Arg<'_>, _: (), _: &Frame<'_>) -> Result<Self, InteropError> {
        match arg {
            Arg::Bool(value) => Ok(value),
            other => Err(InteropError::mismatch::<Self>(other.kind())),
        }
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Primitive(bool::type_info())
    }
}

impl IntoSink for bool {
    nothing_to_resolve!();

    unsafe fn into_sink(
        self,
        _: (),
        sink: &mut dyn Sink,
        _: &Frame<'_>,
    ) -> Result<(), InteropError> {
        sink.bool(self);
        Ok(())
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Primitive(bool::type_info())
    }
}

/// Numbers convert with `as`, from integers and floats alike.
macro_rules! impl_number {
    ($write:ident: $($number:ty),*) => {$(
        impl FromArg for $number {
            nothing_to_resolve!();

            unsafe fn from_arg(arg: Arg<'_>, _: (), _: &Frame<'_>) -> Result<Self, InteropError> {
                match arg {
                    Arg::Integer(value) => Ok(value as $number),
                    Arg::Float(value) => Ok(value as $number),
                    other => Err(InteropError::mismatch::<Self>(other.kind())),
                }
            }

            fn script_type() -> ScriptTypeDescriptor {
                ScriptTypeDescriptor::Primitive(<$number>::type_info())
            }
        }

        impl IntoSink for $number {
            nothing_to_resolve!();

            unsafe fn into_sink(self, _: (), sink: &mut dyn Sink, _: &Frame<'_>) -> Result<(), InteropError> {
                sink.$write(self as _);
                Ok(())
            }

            fn script_type() -> ScriptTypeDescriptor {
                ScriptTypeDescriptor::Primitive(<$number>::type_info())
            }
        }
    )*};
}

impl_number!(integer: i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize);
impl_number!(float: f32, f64);

/// A `u32` other than `u32::MAX`. Unlike the other numbers, out of range is an error.
impl FromArg for NonMaxU32 {
    nothing_to_resolve!();

    unsafe fn from_arg(arg: Arg<'_>, _: (), _: &Frame<'_>) -> Result<Self, InteropError> {
        let value = match arg {
            Arg::Integer(value) => value,
            Arg::Float(value) => value as i64,
            other => return Err(InteropError::mismatch::<Self>(other.kind())),
        };
        u32::try_from(value)
            .ok()
            .and_then(NonMaxU32::new)
            .ok_or_else(|| {
                InteropError::message(format!(
                    "{value} is out of range, expected 0 to {}",
                    NonMaxU32::MAX
                ))
            })
    }

    fn script_type() -> ScriptTypeDescriptor {
        <u32 as FromArg>::script_type()
    }
}

impl IntoSink for NonMaxU32 {
    nothing_to_resolve!();

    unsafe fn into_sink(
        self,
        _: (),
        sink: &mut dyn Sink,
        _: &Frame<'_>,
    ) -> Result<(), InteropError> {
        sink.integer(self.get().into());
        Ok(())
    }

    fn script_type() -> ScriptTypeDescriptor {
        <u32 as IntoSink>::script_type()
    }
}

impl FromArg for String {
    nothing_to_resolve!();

    unsafe fn from_arg(arg: Arg<'_>, _: (), _: &Frame<'_>) -> Result<Self, InteropError> {
        match arg {
            Arg::Str(value) => Ok(value.to_owned()),
            other => Err(InteropError::mismatch::<Self>(other.kind())),
        }
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Primitive(String::type_info())
    }
}

impl IntoSink for String {
    nothing_to_resolve!();

    unsafe fn into_sink(
        self,
        _: (),
        sink: &mut dyn Sink,
        _: &Frame<'_>,
    ) -> Result<(), InteropError> {
        sink.str(&self);
        Ok(())
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Primitive(String::type_info())
    }
}

/// Text types other than `String`, from and to script strings.
macro_rules! impl_text {
    ($($text:ty: from |$from:ident| $from_str:expr, into |$into:ident| $into_str:expr;)*) => {$(
        impl FromArg for $text {
            nothing_to_resolve!();

            unsafe fn from_arg(arg: Arg<'_>, _: (), _: &Frame<'_>) -> Result<Self, InteropError> {
                match arg {
                    Arg::Str($from) => $from_str.ok_or(InteropError::mismatch::<Self>(arg.kind())),
                    other => Err(InteropError::mismatch::<Self>(other.kind())),
                }
            }

            fn script_type() -> ScriptTypeDescriptor {
                ScriptTypeDescriptor::Primitive(<$text>::type_info())
            }
        }

        impl IntoSink for $text {
            nothing_to_resolve!();

            unsafe fn into_sink(self, _: (), sink: &mut dyn Sink, _: &Frame<'_>) -> Result<(), InteropError> {
                let $into = &self;
                sink.str(&$into_str);
                Ok(())
            }

            fn script_type() -> ScriptTypeDescriptor {
                ScriptTypeDescriptor::Primitive(<$text>::type_info())
            }
        }
    )*};
}

impl_text!(
    char: from |text| {
        let mut chars = text.chars();
        chars.next().filter(|_| chars.next().is_none())
    }, into |character| character.to_string();
    Cow<'static, str>: from |text| Some(Cow::Owned(text.to_owned())), into |text| text;
    PathBuf: from |text| Some(PathBuf::from(text)), into |path| path.to_string_lossy();
    OsString: from |text| Some(OsString::from(text)), into |text| text.to_string_lossy();
);

impl IntoSink for &str {
    nothing_to_resolve!();

    unsafe fn into_sink(
        self,
        _: (),
        sink: &mut dyn Sink,
        _: &Frame<'_>,
    ) -> Result<(), InteropError> {
        sink.str(self);
        Ok(())
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Primitive(<&'static str>::type_info())
    }
}

/// `nil` is `None`, and so is a missing argument.
impl<T: FromArg> FromArg for Option<T> {
    type Resolved = T::Resolved;

    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, InteropError> {
        // SAFETY: the caller's guarantee, for the element
        unsafe { T::resolve(schema) }
    }

    unsafe fn from_arg(
        arg: Arg<'_>,
        resolved: T::Resolved,
        frame: &Frame<'_>,
    ) -> Result<Self, InteropError> {
        match arg {
            Arg::Unit => Ok(None),
            // SAFETY: the caller's guarantee, for the element
            other => unsafe { T::from_arg(other, resolved, frame) }.map(Some),
        }
    }

    fn missing() -> Option<Self> {
        Some(None)
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Option(Box::new(T::script_type()))
    }
}

impl<T: IntoSink> IntoSink for Option<T> {
    type Resolved = T::Resolved;

    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, InteropError> {
        // SAFETY: the caller's guarantee, for the element
        unsafe { T::resolve(schema) }
    }

    unsafe fn into_sink(
        self,
        resolved: T::Resolved,
        sink: &mut dyn Sink,
        frame: &Frame<'_>,
    ) -> Result<(), InteropError> {
        match self {
            // SAFETY: the caller's guarantee, for the element
            Some(value) => unsafe { value.into_sink(resolved, sink, frame) },
            None => {
                sink.unit();
                Ok(())
            }
        }
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Option(Box::new(T::script_type()))
    }
}

/// A function that fails returns its error from the call.
impl<T: IntoSink, E: Into<InteropError>> IntoSink for Result<T, E> {
    type Resolved = T::Resolved;

    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, InteropError> {
        // SAFETY: the caller's guarantee, for the element
        unsafe { T::resolve(schema) }
    }

    unsafe fn into_sink(
        self,
        resolved: T::Resolved,
        sink: &mut dyn Sink,
        frame: &Frame<'_>,
    ) -> Result<(), InteropError> {
        // SAFETY: the caller's guarantee, for the value
        unsafe { self.map_err(Into::into)?.into_sink(resolved, sink, frame) }
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Fallible(Box::new(T::script_type()))
    }
}

/// The element at `index` of a table's sequence part.
///
/// # Safety
/// As for [`FromArg::from_arg`].
unsafe fn read_element<T: FromArg>(
    table: &dyn ArgTable,
    index: usize,
    resolved: T::Resolved,
    frame: &Frame<'_>,
) -> Result<T, InteropError> {
    let mut element = None;
    table.with_index(index, &mut |arg| {
        // SAFETY: the caller's guarantee
        element = Some(unsafe { T::from_arg(arg, resolved, frame) }?);
        Ok(())
    })?;
    element
        .or_else(T::missing)
        .ok_or(InteropError::MissingElement { index })
}

/// The sequence part of a table.
impl<T: FromArg> FromArg for Vec<T> {
    type Resolved = T::Resolved;

    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, InteropError> {
        // SAFETY: the caller's guarantee, for the element
        unsafe { T::resolve(schema) }
    }

    unsafe fn from_arg(
        arg: Arg<'_>,
        resolved: T::Resolved,
        frame: &Frame<'_>,
    ) -> Result<Self, InteropError> {
        let Arg::Table(table) = arg else {
            return Err(InteropError::mismatch::<Self>(arg.kind()));
        };
        let length = table.len();
        let mut elements = Vec::with_capacity(list_capacity(length));
        for index in 0..length {
            // SAFETY: the caller's guarantee, for each element
            elements.push(unsafe { read_element(table, index, resolved, frame) }?);
        }
        Ok(elements)
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::List(Box::new(T::script_type()))
    }
}

impl<T: IntoSink> IntoSink for Vec<T> {
    type Resolved = T::Resolved;

    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, InteropError> {
        // SAFETY: the caller's guarantee, for the element
        unsafe { T::resolve(schema) }
    }

    unsafe fn into_sink(
        self,
        resolved: T::Resolved,
        sink: &mut dyn Sink,
        frame: &Frame<'_>,
    ) -> Result<(), InteropError> {
        let size_hint = self.len();
        let mut elements = self.into_iter();
        sink.list(size_hint, &mut |list| {
            for element in elements.by_ref() {
                let mut element = Some(element);
                // SAFETY: the caller's guarantee, for each element
                list.push(&mut |sink| unsafe { write_once(&mut element, resolved, sink, frame) })?;
            }
            Ok(())
        })
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::List(Box::new(T::script_type()))
    }
}

/// Other sequences, through `Vec`'s conversions.
macro_rules! impl_sequence {
    ($([$($generics:tt)*] $sequence:ty: |$elements:ident| $from_vec:expr, where [$($bounds:tt)*];)*) => {$(
        impl<T: FromArg, $($generics)*> FromArg for $sequence where $($bounds)* {
            type Resolved = T::Resolved;

            unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, InteropError> {
                // SAFETY: the caller's guarantee, for the element
                unsafe { T::resolve(schema) }
            }

            unsafe fn from_arg(arg: Arg<'_>, resolved: T::Resolved, frame: &Frame<'_>) -> Result<Self, InteropError> {
                // SAFETY: the caller's guarantee, for the element
                let $elements = unsafe { Vec::<T>::from_arg(arg, resolved, frame) }?;
                $from_vec.ok_or(InteropError::mismatch::<Self>(arg.kind()))
            }

            fn script_type() -> ScriptTypeDescriptor {
                <Vec<T> as FromArg>::script_type()
            }
        }

        impl<T: IntoSink, $($generics)*> IntoSink for $sequence {
            type Resolved = T::Resolved;

            unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, InteropError> {
                // SAFETY: the caller's guarantee, for the element
                unsafe { T::resolve(schema) }
            }

            unsafe fn into_sink(self, resolved: T::Resolved, sink: &mut dyn Sink, frame: &Frame<'_>) -> Result<(), InteropError> {
                // SAFETY: the caller's guarantee, for the element
                unsafe { self.into_iter().collect::<Vec<T>>().into_sink(resolved, sink, frame) }
            }

            fn script_type() -> ScriptTypeDescriptor {
                <Vec<T> as IntoSink>::script_type()
            }
        }
    )*};
}

impl_sequence!(
    [const N: usize] [T; N]: |elements| elements.try_into().ok(), where [];
    [] VecDeque<T>: |elements| Some(elements.into()), where [];
    [S] HashSet<T, S>: |elements| Some(elements.into_iter().collect()),
        where [T: Eq + std::hash::Hash, S: BuildHasher + Default];
    [S] bevy_platform::collections::HashSet<T, S>: |elements| Some(elements.into_iter().collect()),
        where [T: Eq + std::hash::Hash, S: BuildHasher + Default];
);

/// Maps read every entry of a table, with keys of any type.
macro_rules! impl_map {
    ($($map:ident)::+) => {
        impl<K, V, S> FromArg for $($map)::+<K, V, S>
        where
            K: FromArg + Eq + std::hash::Hash,
            V: FromArg,
            S: BuildHasher + Default,
        {
            type Resolved = (K::Resolved, V::Resolved);

            unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, InteropError> {
                // SAFETY: the caller's guarantee, for keys and values
                unsafe { Ok((K::resolve(schema)?, V::resolve(schema)?)) }
            }

            unsafe fn from_arg(
                arg: Arg<'_>,
                (key_resolved, value_resolved): Self::Resolved,
                frame: &Frame<'_>,
            ) -> Result<Self, InteropError> {
                let Arg::Table(table) = arg else {
                    return Err(InteropError::mismatch::<Self>(arg.kind()));
                };
                let mut map = Self::default();
                table.for_each(&mut |key, value| {
                    // SAFETY: the caller's guarantee, for keys and values
                    unsafe {
                        map.insert(
                            K::from_arg(key, key_resolved, frame)?,
                            V::from_arg(value, value_resolved, frame)?,
                        );
                    }
                    Ok(())
                })?;
                Ok(map)
            }

            fn script_type() -> ScriptTypeDescriptor {
                ScriptTypeDescriptor::Map(Box::new(K::script_type()), Box::new(V::script_type()))
            }
        }

        impl<K: IntoSink, V: IntoSink, S> IntoSink for $($map)::+<K, V, S> {
            type Resolved = (K::Resolved, V::Resolved);

            unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, InteropError> {
                // SAFETY: the caller's guarantee, for keys and values
                unsafe { Ok((K::resolve(schema)?, V::resolve(schema)?)) }
            }

            unsafe fn into_sink(
                self,
                (key_resolved, value_resolved): Self::Resolved,
                sink: &mut dyn Sink,
                frame: &Frame<'_>,
            ) -> Result<(), InteropError> {
                let size_hint = self.len();
                let mut entries = self.into_iter();
                sink.map(size_hint, &mut |map| {
                    for (key, value) in entries.by_ref() {
                        let (mut key, mut value) = (Some(key), Some(value));
                        // SAFETY: the caller's guarantee, for keys and values
                        map.insert(
                            &mut |sink| unsafe { write_once(&mut key, key_resolved, sink, frame) },
                            &mut |sink| unsafe { write_once(&mut value, value_resolved, sink, frame) },
                        )?;
                    }
                    Ok(())
                })
            }

            fn script_type() -> ScriptTypeDescriptor {
                ScriptTypeDescriptor::Map(Box::new(K::script_type()), Box::new(V::script_type()))
            }
        }
    };
}

impl_map!(StdHashMap);
impl_map!(bevy_platform::collections::HashMap);

/// A function argument, retained to keep it past the call.
impl FromArg for Arc<dyn Callable> {
    nothing_to_resolve!();

    unsafe fn from_arg(arg: Arg<'_>, _: (), _: &Frame<'_>) -> Result<Self, InteropError> {
        match arg {
            Arg::Function(function) => Ok(function.retain()),
            other => Err(InteropError::mismatch::<Self>(other.kind())),
        }
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Function
    }
}

impl IntoSink for Arc<dyn Callable> {
    nothing_to_resolve!();

    unsafe fn into_sink(
        self,
        _: (),
        sink: &mut dyn Sink,
        _: &Frame<'_>,
    ) -> Result<(), InteropError> {
        sink.function(self);
        Ok(())
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Function
    }
}

/// Tuples are several values (`return a, b` in Lua), through [`Sink::multiple`], and read from a table's sequence part.
macro_rules! impl_tuple {
    ($(($T:ident, $value:ident, $resolved:ident)),*) => {
        impl<$($T: FromArg),*> FromArg for ($($T,)*) {
            type Resolved = ($($T::Resolved,)*);

            unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, InteropError> {
                // SAFETY: the caller's guarantee, for each value
                unsafe { Ok(($($T::resolve(schema)?,)*)) }
            }

            unsafe fn from_arg(
                arg: Arg<'_>,
                ($($resolved,)*): Self::Resolved,
                frame: &Frame<'_>,
            ) -> Result<Self, InteropError> {
                let Arg::Table(table) = arg else {
                    return Err(InteropError::mismatch::<Self>(arg.kind()));
                };
                let mut index = 0..;
                // SAFETY: the caller's guarantee, for each value
                $(let $value = unsafe { read_element(table, index.next().unwrap_or_default(), $resolved, frame) }?;)*
                Ok(($($value,)*))
            }

            fn script_type() -> ScriptTypeDescriptor {
                ScriptTypeDescriptor::Tuple(vec![$($T::script_type()),*])
            }
        }

        impl<$($T: IntoSink),*> IntoSink for ($($T,)*) {
            type Resolved = ($($T::Resolved,)*);

            unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, InteropError> {
                // SAFETY: the caller's guarantee, for each value
                unsafe { Ok(($($T::resolve(schema)?,)*)) }
            }

            unsafe fn into_sink(
                self,
                ($($resolved,)*): Self::Resolved,
                sink: &mut dyn Sink,
                frame: &Frame<'_>,
            ) -> Result<(), InteropError> {
                let ($($value,)*) = self;
                $(let mut $value = Some($value);)*
                sink.multiple([$(stringify!($T)),*].len(), &mut |values| {
                    // SAFETY: the caller's guarantee, for each value
                    $(values.push(&mut |sink| unsafe { write_once(&mut $value, $resolved, sink, frame) })?;)*
                    Ok(())
                })
            }

            fn script_type() -> ScriptTypeDescriptor {
                ScriptTypeDescriptor::Tuple(vec![$($T::script_type()),*])
            }
        }
    };
}

variadics_please::all_tuples!(impl_tuple, 1, 12, T, value, resolved);
