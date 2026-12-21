//! How scripts see a value when reading or writing it in place (`t.translation.x`, `t.translation.x = 1`), decided per
//! type once, when the schema is built.
//!
//! Value types (numbers, strings, ...) are copied out and in through typed functions, `Option`s are `nil` or their
//! inner value, reached through `Some[0]`, everything else stays a reference:
//! ```text
//! get t.translation.x:  read-claim the root, walk the place, reprs[f32].read(ptr) -> sink.float
//! get t.translation:    sink.reference(t.translation)
//! set t.translation = v: v read into an owned value, then write-claim the root and apply it by reflection
//! ```

use crate::{Arg, ArgTable, CallError, Frame, FromArg, IntoSink, ReferenceArg, Sink};
use bevy_ecs::ptr::{Ptr, PtrMut};
use bevy_mod_scripting_reference::{Reference, ReferenceError};
use bevy_mod_scripting_schema::{
    Backing, ElementKey, MemberKey, PlaceError, Schema, SchemaId, TypeIndex,
};
use bevy_platform::collections::HashMap as BevyHashMap;
use bevy_reflect::{
    PartialReflect, Reflect, ReflectMut, Type, TypeInfo, TypeRegistry,
    array::DynamicArray,
    enums::{DynamicEnum, DynamicVariant, VariantInfo},
    list::DynamicList,
    map::{DynamicMap, Map},
    set::{DynamicSet, Set},
    structs::DynamicStruct,
    tuple::DynamicTuple,
    tuple_struct::DynamicTupleStruct,
};
use std::{
    any::{Any, TypeId},
    borrow::Cow,
    collections::HashMap,
    collections::HashMap as StdHashMap,
    ffi::OsString,
    path::PathBuf,
};

/// How scripts see values of one type, see the [module docs](self).
#[derive(Clone, Copy)]
pub enum ScriptRepr {
    /// Copied out and in
    Value(ValueRepr),
    /// `nil` for `None`, else the inner value, as its own type's repr says
    Option {
        /// The inner type
        inner: TypeIndex,
        /// `Some`'s field, which the inner value is reached by
        some: MemberKey,
    },
    /// A reference into the value
    Reference,
    /// A reference when read; written whole from a table through its conversion (`Vec<f32>`, `HashMap<String, f32>`),
    /// without reflection. Otherwise as [`ScriptRepr::Reference`]
    Container(ContainerRepr),
}

/// The typed conversions of a value type, see [`ReprRegistry::register_value`].
#[derive(Clone, Copy)]
pub struct ValueRepr {
    read: unsafe fn(Ptr<'_>, &mut dyn Sink, &Frame<'_>) -> Result<(), CallError>,
    write: unsafe fn(&Frame<'_>, &Reference, Arg<'_>) -> Result<(), CallError>,
    /// Into a value already write-claimed, an element of a list or array being written
    write_in_place: unsafe fn(PtrMut<'_>, Arg<'_>, &Frame<'_>) -> Result<(), CallError>,
    boxed: fn(Arg<'_>, &Frame<'_>) -> Result<Box<dyn PartialReflect>, CallError>,
    /// `size_of::<T>()`: the stride of arrays of it
    size: usize,
}

impl ValueRepr {
    fn of<T>() -> Self
    where
        T: FromArg<Resolved = ()> + IntoSink<Resolved = ()> + PartialReflect + Clone,
    {
        Self {
            read: read_value::<T>,
            write: write_value::<T>,
            write_in_place: write_in_place_value::<T>,
            boxed: boxed_value::<T>,
            size: size_of::<T>(),
        }
    }
}

/// The typed conversions of a container of values, see [`ScriptRepr::Container`].
#[derive(Clone, Copy)]
pub struct ContainerRepr {
    write: unsafe fn(&Frame<'_>, &Reference, Arg<'_>) -> Result<(), CallError>,
    boxed: fn(Arg<'_>, &Frame<'_>) -> Result<Box<dyn PartialReflect>, CallError>,
}

impl ContainerRepr {
    fn of<T: FromArg<Resolved: NothingResolved> + PartialReflect>() -> Self {
        Self {
            write: write_value::<T>,
            boxed: boxed_value::<T>,
        }
    }
}

/// What a conversion resolves to when nothing in it depends on the schema: `()`, or a map's `((), ())`.
trait NothingResolved: Copy {
    /// The only value
    const NOTHING: Self;
}

impl NothingResolved for () {
    const NOTHING: Self = ();
}

impl<A: NothingResolved, B: NothingResolved> NothingResolved for (A, B) {
    const NOTHING: Self = (A::NOTHING, B::NOTHING);
}

/// # Safety
/// `value` points to a `T`.
unsafe fn read_value<T: IntoSink<Resolved = ()> + Clone>(
    value: Ptr<'_>,
    sink: &mut dyn Sink,
    frame: &Frame<'_>,
) -> Result<(), CallError> {
    // SAFETY: the caller's guarantee; `()` is what `T` resolves to whatever the schema
    unsafe { value.deref::<T>().clone().into_sink((), sink, frame) }
}

/// Converts `arg` before claiming, so the conversion may read the world (even the same root).
///
/// # Safety
/// `reference` reaches a `T`.
unsafe fn write_value<T: FromArg<Resolved: NothingResolved>>(
    frame: &Frame<'_>,
    reference: &Reference,
    arg: Arg<'_>,
) -> Result<(), CallError> {
    // SAFETY: what `T` resolves to doesn't depend on the schema
    let converted = unsafe { T::from_arg(arg, T::Resolved::NOTHING, frame) }?;
    with_target(frame, reference, |target| {
        // SAFETY: the caller's guarantee
        *unsafe { target.deref_mut::<T>() } = converted;
        Ok(())
    })
}

/// # Safety
/// `target` points to a `T`, write-claimed.
unsafe fn write_in_place_value<T: FromArg<Resolved = ()>>(
    target: PtrMut<'_>,
    arg: Arg<'_>,
    frame: &Frame<'_>,
) -> Result<(), CallError> {
    // SAFETY: `()` is what `T` resolves to whatever the schema
    let converted = unsafe { T::from_arg(arg, (), frame) }?;
    // SAFETY: the caller's guarantee
    *unsafe { target.deref_mut::<T>() } = converted;
    Ok(())
}

fn boxed_value<T: FromArg<Resolved: NothingResolved> + PartialReflect>(
    arg: Arg<'_>,
    frame: &Frame<'_>,
) -> Result<Box<dyn PartialReflect>, CallError> {
    // SAFETY: what `T` resolves to doesn't depend on the schema
    Ok(Box::new(unsafe {
        T::from_arg(arg, T::Resolved::NOTHING, frame)
    }?))
}

/// The value types, built into [`Reprs`] for a schema. By default the numbers, `bool`, `char`, `()` and the text
/// types (`String`, `Cow<'static, str>`, `PathBuf`, `OsString`).
pub struct ReprRegistry {
    values: HashMap<TypeId, ValueRepr>,
    containers: HashMap<TypeId, ContainerRepr>,
}

impl Default for ReprRegistry {
    fn default() -> Self {
        let mut registry = Self {
            values: HashMap::new(),
            containers: HashMap::new(),
        };
        registry
            .register_value::<i8>()
            .register_value::<i16>()
            .register_value::<i32>()
            .register_value::<i64>()
            .register_value::<i128>()
            .register_value::<isize>()
            .register_value::<u8>()
            .register_value::<u16>()
            .register_value::<u32>()
            .register_value::<u64>()
            .register_value::<u128>()
            .register_value::<usize>()
            .register_value::<f32>()
            .register_value::<f64>()
            .register_value::<bool>()
            .register_value::<char>()
            .register_value::<()>()
            .register_value::<String>()
            .register_value::<Cow<'static, str>>()
            .register_value::<PathBuf>()
            .register_value::<OsString>();
        registry
    }
}

impl ReprRegistry {
    /// Makes `T`, and `Option<T>`, value types: copied out of and into places by their conversions. `Vec<T>` and
    /// `HashMap<String, T>` (std's and bevy's) become typed [containers](ScriptRepr::Container).
    pub fn register_value<T>(&mut self) -> &mut Self
    where
        T: FromArg<Resolved = ()> + IntoSink<Resolved = ()> + Reflect + Clone,
        Option<T>: Reflect,
        Vec<T>: Reflect,
        StdHashMap<String, T>: Reflect,
        BevyHashMap<String, T>: Reflect,
    {
        self.values.insert(TypeId::of::<T>(), ValueRepr::of::<T>());
        self.values
            .insert(TypeId::of::<Option<T>>(), ValueRepr::of::<Option<T>>());
        self.containers
            .insert(TypeId::of::<Vec<T>>(), ContainerRepr::of::<Vec<T>>());
        self.containers.insert(
            TypeId::of::<StdHashMap<String, T>>(),
            ContainerRepr::of::<StdHashMap<String, T>>(),
        );
        self.containers.insert(
            TypeId::of::<BevyHashMap<String, T>>(),
            ContainerRepr::of::<BevyHashMap<String, T>>(),
        );
        self
    }

    /// The repr of every type in `schema`. Types added to the schema later are references until rebuilt.
    pub fn build(&self, schema: &Schema, registry: &TypeRegistry) -> Reprs {
        let (reprs, type_infos) = (0..schema.next_type_index().0)
            .map(|index| {
                let type_info = schema
                    .type_table(TypeIndex(index))
                    .and_then(|table| table.backing.type_id())
                    .and_then(|type_id| registry.get_type_info(type_id));
                let repr = type_info.map_or(ScriptRepr::Reference, |type_info| {
                    self.repr_of(schema, type_info)
                });
                (repr, type_info)
            })
            .unzip();
        Reprs {
            schema: schema.id(),
            reprs,
            type_infos,
        }
    }

    fn repr_of(&self, schema: &Schema, type_info: &TypeInfo) -> ScriptRepr {
        if let Some(value) = self.values.get(&type_info.type_id()) {
            return ScriptRepr::Value(*value);
        }
        if let Some(container) = self.containers.get(&type_info.type_id()) {
            return ScriptRepr::Container(*container);
        }
        if let TypeInfo::Enum(enum_info) = type_info
            && enum_info.type_path_table().module_path() == Some("core::option")
            && enum_info.type_path_table().ident() == Some("Option")
            && let Some(variant_index) = enum_info.index_of("Some")
            && let Some(VariantInfo::Tuple(some)) = enum_info.variant_at(variant_index)
            && let Some(field) = some.field_at(0)
            && let Some(inner) = schema.type_index_of(field.type_id())
        {
            return ScriptRepr::Option {
                inner,
                some: MemberKey::VariantFieldIndex {
                    variant_index: variant_index as u32,
                    index: 0,
                },
            };
        }
        ScriptRepr::Reference
    }
}

/// The repr of every type of a schema, by [`TypeIndex`], see [`ReprRegistry::build`]. Reads and writes values in
/// place for the language's `__index` / `__newindex`.
pub struct Reprs {
    /// The schema the reprs are indexed by, the only one they're used with
    schema: SchemaId,
    reprs: Vec<ScriptRepr>,
    type_infos: Vec<Option<&'static TypeInfo>>,
}

impl Reprs {
    /// The repr of `type_index`: a reference if unknown.
    pub fn repr(&self, type_index: TypeIndex) -> ScriptRepr {
        self.reprs
            .get(type_index.0 as usize)
            .copied()
            .unwrap_or(ScriptRepr::Reference)
    }

    /// [`CallError::OtherSchema`] unless the frame's schema is the one the reprs were built from.
    fn check_schema(&self, frame: &Frame<'_>) -> Result<(), CallError> {
        match self.schema.matches(frame.schema()?.id()) {
            true => Ok(()),
            false => Err(CallError::OtherSchema),
        }
    }

    fn type_info(&self, type_index: TypeIndex) -> Option<&'static TypeInfo> {
        self.type_infos
            .get(type_index.0 as usize)
            .copied()
            .flatten()
    }

    fn mismatch(&self, type_index: TypeIndex, arg: Arg<'_>) -> CallError {
        CallError::Mismatch {
            expected: self.type_info(type_index).map_or(
                "a value of a type unknown to the schema",
                TypeInfo::type_path,
            ),
            received: arg.kind(),
        }
    }

    /// Writes the value `reference` reaches into `sink`, as its type's repr says.
    pub fn get(
        &self,
        frame: &Frame<'_>,
        reference: &Reference,
        sink: &mut dyn Sink,
    ) -> Result<(), CallError> {
        self.check_schema(frame)?;
        match self.repr(reference.place().end_type()) {
            ScriptRepr::Reference | ScriptRepr::Container(_) => {
                sink.reference(reference.clone());
                Ok(())
            }
            ScriptRepr::Value(value) => {
                let (world, schema) = (frame.world()?, frame.schema()?);
                let base = reference.base();
                world
                    .with_read_access(base, || {
                        // SAFETY: read-claimed for the closure; the place starts at the root's type (an invariant of
                        // `Reference`) and ends at the value type's
                        unsafe {
                            let end = reference
                                .place()
                                .walk(schema, base.ptr(world)?)
                                .map_err(ReferenceError::from)?;
                            (value.read)(end, sink, frame)
                        }
                    })
                    .map_err(|_| ReferenceError::CannotClaim { write: false })?
            }
            ScriptRepr::Option { inner, some } => {
                let option_type = reference.place().end_type();
                let mut some_reference = reference.clone();
                some_reference
                    .field(frame.schema()?, some)
                    .map_err(ReferenceError::from)?;
                match self.repr(inner) {
                    // handed out unread, so check `Some` first
                    ScriptRepr::Reference | ScriptRepr::Container(_) => {
                        match self.is_some(frame, &some_reference, option_type)? {
                            true => sink.reference(some_reference),
                            false => sink.unit(),
                        }
                        Ok(())
                    }
                    // the rest find `None` in their own walk
                    _ => match self.get(frame, &some_reference, sink) {
                        Err(CallError::Reference(ReferenceError::Place(error)))
                            if is_none(&error, option_type) =>
                        {
                            sink.unit();
                            Ok(())
                        }
                        read => read,
                    },
                }
            }
        }
    }

    /// Whether `some`, a reference through `Some[0]` of an option of `option_type`, reaches a value: it's `Some`.
    fn is_some(
        &self,
        frame: &Frame<'_>,
        some: &Reference,
        option_type: TypeIndex,
    ) -> Result<bool, CallError> {
        let (world, schema) = (frame.world()?, frame.schema()?);
        let base = some.base();
        let walked = world
            .with_read_access(base, || {
                // SAFETY: read-claimed for the closure, the place starts at the root's type
                unsafe {
                    base.ptr(world)
                        .map(|root| some.place().walk(schema, root).map(|_| ()))
                }
            })
            .map_err(|_| ReferenceError::CannotClaim { write: false })??;
        match walked {
            Ok(()) => Ok(true),
            Err(error) if is_none(&error, option_type) => Ok(false),
            Err(error) => Err(ReferenceError::from(error).into()),
        }
    }

    /// Writes `value` into the place `reference` reaches: value types and typed containers through their conversion,
    /// other lists, arrays, maps and sets from tables element by element (no dynamic value), the rest through reflection,
    /// `value` read into an owned value first (so `t.a = t.b` on one root doesn't conflict).
    pub fn set(
        &self,
        frame: &Frame<'_>,
        reference: &Reference,
        value: Arg<'_>,
    ) -> Result<(), CallError> {
        self.check_schema(frame)?;
        let end_type = reference.place().end_type();
        match (self.repr(end_type), value) {
            // SAFETY: the reference ends at the value type
            (ScriptRepr::Value(repr), value) => {
                return unsafe { (repr.write)(frame, reference, value) };
            }
            // SAFETY: the reference ends at the container type
            (ScriptRepr::Container(repr), Arg::Table(_)) => {
                return unsafe { (repr.write)(frame, reference, value) };
            }
            (ScriptRepr::Reference, Arg::Table(table))
                if self.set_from_table(frame, reference, end_type, table)? =>
            {
                return Ok(());
            }
            _ => {}
        }
        let converted = self.boxed(frame, end_type, value)?;
        let reflect_from_ptr = reflect_from_ptr(frame.schema()?, end_type)?;
        with_target(frame, reference, |target| {
            // SAFETY: the target is of the type `reflect_from_ptr` is for, written for the closure only
            let target = unsafe { &mut *reflect_from_ptr(target.as_ptr().cast()) };
            target
                .as_partial_reflect_mut()
                .try_apply(converted.as_ref())
                .map_err(|error| CallError::Custom(Box::new(error)))
        })
    }

    /// `arg` as an owned value of `type_index`, to apply by reflection. A struct built from a table has only the
    /// fields the table has.
    pub fn boxed(
        &self,
        frame: &Frame<'_>,
        type_index: TypeIndex,
        arg: Arg<'_>,
    ) -> Result<Box<dyn PartialReflect>, CallError> {
        match (self.repr(type_index), arg) {
            (ScriptRepr::Value(value), arg) => (value.boxed)(arg, frame),
            (_, Arg::Reference(source)) if source.place().end_type() == type_index => {
                copied(frame, source)
            }
            (ScriptRepr::Option { .. }, Arg::Unit) => {
                Ok(self.option(type_index, DynamicEnum::new("None", DynamicVariant::Unit)))
            }
            (ScriptRepr::Option { inner, .. }, arg) => {
                let inner = self.boxed(frame, inner, arg)?;
                let some = DynamicVariant::Tuple(DynamicTuple::from_iter([inner]));
                Ok(self.option(type_index, DynamicEnum::new("Some", some)))
            }
            (ScriptRepr::Container(container), Arg::Table(_)) => (container.boxed)(arg, frame),
            (ScriptRepr::Reference | ScriptRepr::Container(_), Arg::Reference(source)) => {
                copied(frame, source)
            }
            (ScriptRepr::Reference, Arg::Table(table)) => {
                self.built_from_table(frame, type_index, table)
            }
            // a unit variant of the enum is its value, i.e. `Shape.Empty`, copied from the schema's constant
            (ScriptRepr::Reference, Arg::Variant(enum_index, variant_index))
                if enum_index == type_index =>
            {
                frame
                    .schema()?
                    .type_table(type_index)
                    .and_then(|table| table.unit_value(variant_index))
                    .and_then(|unit| unit.reflect_clone().ok())
                    .map(|unit| unit.into_partial_reflect())
                    .ok_or_else(|| self.mismatch(type_index, arg))
            }
            (ScriptRepr::Reference | ScriptRepr::Container(_), arg) => {
                Err(self.mismatch(type_index, arg))
            }
        }
    }

    /// Writes `table` into the list, array, map or set `reference` reaches, without building a dynamic one: elements
    /// of value types in place through their conversion, others converted before claiming, then applied, pushed or
    /// inserted. Like `try_apply`, a failing element leaves the ones before it written. `false` if `type_index` isn't
    /// a container, or an element converted to a stand-in (a dynamic value): reflection may still convert those.
    fn set_from_table(
        &self,
        frame: &Frame<'_>,
        reference: &Reference,
        type_index: TypeIndex,
        table: &dyn ArgTable,
    ) -> Result<bool, CallError> {
        let schema = frame.schema()?;
        let mismatch = || self.mismatch(type_index, Arg::Table(table));
        match self.type_info(type_index) {
            Some(TypeInfo::List(list)) => {
                let element = element_index(schema, list.item_ty())?;
                self.set_list(frame, reference, type_index, element, table)
            }
            // arrays have no `ReflectFromPtr`: values by stride, the rest each through its own place
            Some(TypeInfo::Array(array)) => {
                if table.len() != array.capacity() {
                    return Err(mismatch());
                }
                let element = element_index(schema, array.item_ty())?;
                if let ScriptRepr::Value(value) = self.repr(element) {
                    with_target(frame, reference, |mut target| {
                        for index in 0..table.len() {
                            // SAFETY: the target is a concrete array of the element's value type (walks check
                            // concrete types), its elements `size` apart
                            let mut slot =
                                unsafe { target.reborrow().byte_add(index * value.size) };
                            // SAFETY: a value of the element's value type, write-claimed
                            let found = table.with_index(index, &mut |arg| unsafe {
                                (value.write_in_place)(slot.reborrow(), arg, frame)
                            })?;
                            if !found {
                                return Err(CallError::MissingElement { index });
                            }
                        }
                        Ok(())
                    })?;
                    return Ok(true);
                }
                // all converted first, so `a = {a[2], a[1]}` reads `a` before writing it
                let elements = self.boxed_sequence(frame, element, table)?;
                for (index, value) in elements.into_iter().enumerate() {
                    let mut element_reference = reference.clone();
                    element_reference
                        .element(schema, ElementKey::Position(index))
                        .map_err(ReferenceError::from)?;
                    write_reflected(frame, &element_reference, element, |target| {
                        target
                            .try_apply(&*value)
                            .map_err(|error| CallError::Custom(Box::new(error)))
                    })?;
                }
                Ok(true)
            }
            Some(TypeInfo::Map(map)) => {
                let key = element_index(schema, map.key_ty())?;
                let value = element_index(schema, map.value_ty())?;
                let entries = self.boxed_entries(frame, key, value, table)?;
                let concrete = entries.iter().all(|(entry_key, entry_value)| {
                    is_concrete(schema, key, &**entry_key)
                        && is_concrete(schema, value, &**entry_value)
                });
                if !concrete {
                    return Ok(false);
                }
                write_reflected(frame, reference, type_index, |target| {
                    let ReflectMut::Map(target) = target.reflect_mut() else {
                        return Err(mismatch());
                    };
                    target.drain();
                    for (entry_key, entry_value) in entries {
                        target.insert_boxed(entry_key, entry_value);
                    }
                    Ok(())
                })
                .map(|()| true)
            }
            Some(TypeInfo::Set(set)) => {
                let element = element_index(schema, set.value_ty())?;
                let elements = self.boxed_sequence(frame, element, table)?;
                if !elements
                    .iter()
                    .all(|value| is_concrete(schema, element, &**value))
                {
                    return Ok(false);
                }
                write_reflected(frame, reference, type_index, |target| {
                    let ReflectMut::Set(target) = target.reflect_mut() else {
                        return Err(mismatch());
                    };
                    target.drain();
                    for value in elements {
                        target.insert_boxed(value);
                    }
                    Ok(())
                })
                .map(|()| true)
            }
            _ => Ok(false),
        }
    }

    /// [`Reprs::set_from_table`] for a list of `element`s: values written in place, the rest applied.
    fn set_list(
        &self,
        frame: &Frame<'_>,
        reference: &Reference,
        type_index: TypeIndex,
        element: TypeIndex,
        table: &dyn ArgTable,
    ) -> Result<bool, CallError> {
        let schema = frame.schema()?;
        let length = table.len();
        let mismatch = || self.mismatch(type_index, Arg::Table(table));
        if let ScriptRepr::Value(value) = self.repr(element) {
            // value conversions don't read the world, so they run under the claim
            return write_reflected(frame, reference, type_index, |target| {
                truncate(target, length).ok_or_else(mismatch)?;
                for index in 0..length {
                    let found = table.with_index(index, &mut |arg| match slot(target, index) {
                        Some(slot) => {
                            let slot = concrete_mut(schema, element, slot)?;
                            // SAFETY: a value of the element's value type, under the target's write claim
                            unsafe { (value.write_in_place)(slot, arg, frame) }
                        }
                        None => push(target, (value.boxed)(arg, frame)?).ok_or_else(mismatch),
                    })?;
                    if !found {
                        return Err(CallError::MissingElement { index });
                    }
                }
                Ok(())
            })
            .map(|()| true);
        }
        let elements = self.boxed_sequence(frame, element, table)?;
        if !elements
            .iter()
            .all(|value| is_concrete(schema, element, &**value))
        {
            return Ok(false);
        }
        write_reflected(frame, reference, type_index, |target| {
            truncate(target, length).ok_or_else(mismatch)?;
            for (index, value) in elements.into_iter().enumerate() {
                match slot(target, index) {
                    Some(slot) => slot
                        .try_apply(&*value)
                        .map_err(|error| CallError::Custom(Box::new(error)))?,
                    None => push(target, value).ok_or_else(mismatch)?,
                }
            }
            Ok(())
        })
        .map(|()| true)
    }

    /// A table's sequence part as owned values of `element`.
    fn boxed_sequence(
        &self,
        frame: &Frame<'_>,
        element: TypeIndex,
        table: &dyn ArgTable,
    ) -> Result<Vec<Box<dyn PartialReflect>>, CallError> {
        let mut elements = Vec::with_capacity(table.len());
        for index in 0..table.len() {
            let found = table.with_index(index, &mut |arg| {
                elements.push(self.boxed(frame, element, arg)?);
                Ok(())
            })?;
            if !found {
                return Err(CallError::MissingElement { index });
            }
        }
        Ok(elements)
    }

    /// A table's entries as owned keys of `key` and values of `value`.
    fn boxed_entries(
        &self,
        frame: &Frame<'_>,
        key: TypeIndex,
        value: TypeIndex,
        table: &dyn ArgTable,
    ) -> Result<Vec<(Box<dyn PartialReflect>, Box<dyn PartialReflect>)>, CallError> {
        let mut entries = Vec::new();
        table.for_each(&mut |entry_key, entry_value| {
            entries.push((
                self.boxed(frame, key, entry_key)?,
                self.boxed(frame, value, entry_value)?,
            ));
            Ok(())
        })?;
        Ok(entries)
    }

    fn option(&self, type_index: TypeIndex, mut option: DynamicEnum) -> Box<dyn PartialReflect> {
        option.set_represented_type(self.type_info(type_index));
        Box::new(option)
    }

    /// A list, array, map or set of `type_index` built from a table's elements.
    fn built_from_table(
        &self,
        frame: &Frame<'_>,
        type_index: TypeIndex,
        table: &dyn ArgTable,
    ) -> Result<Box<dyn PartialReflect>, CallError> {
        let schema = frame.schema()?;
        let type_info = self.type_info(type_index);
        Ok(match type_info {
            Some(TypeInfo::List(list)) => {
                let element = element_index(schema, list.item_ty())?;
                let mut dynamic = DynamicList::default();
                for value in self.boxed_sequence(frame, element, table)? {
                    dynamic.push_box(value);
                }
                dynamic.set_represented_type(type_info);
                Box::new(dynamic)
            }
            Some(TypeInfo::Array(array)) => {
                let element = element_index(schema, array.item_ty())?;
                let elements = self.boxed_sequence(frame, element, table)?;
                let mut dynamic = DynamicArray::new(elements.into_boxed_slice());
                dynamic.set_represented_type(type_info);
                Box::new(dynamic)
            }
            Some(TypeInfo::Set(set)) => {
                let element = element_index(schema, set.value_ty())?;
                let mut dynamic = DynamicSet::default();
                for value in self.boxed_sequence(frame, element, table)? {
                    dynamic.insert_boxed(value);
                }
                dynamic.set_represented_type(type_info);
                Box::new(dynamic)
            }
            Some(TypeInfo::Map(map)) => {
                let key = element_index(schema, map.key_ty())?;
                let value = element_index(schema, map.value_ty())?;
                let mut dynamic = DynamicMap::default();
                for (entry_key, entry_value) in self.boxed_entries(frame, key, value, table)? {
                    dynamic.insert_boxed(entry_key, entry_value);
                }
                dynamic.set_represented_type(type_info);
                Box::new(dynamic)
            }
            // only the fields the table has: applied onto a value, the others are kept
            Some(TypeInfo::Struct(info)) => {
                let mut dynamic = DynamicStruct::default();
                for field in info.iter() {
                    let field_type = element_index(schema, *field.ty())?;
                    table.with_key(Arg::Str(field.name()), &mut |arg| {
                        if !matches!(arg, Arg::Unit) {
                            dynamic.insert_boxed(field.name(), self.boxed(frame, field_type, arg)?);
                        }
                        Ok(())
                    })?;
                }
                dynamic.set_represented_type(type_info);
                Box::new(dynamic)
            }
            Some(TypeInfo::TupleStruct(info)) => {
                let mut dynamic = DynamicTupleStruct::default();
                for (index, field) in info.iter().enumerate() {
                    let field_type = element_index(schema, *field.ty())?;
                    let found = table.with_index(index, &mut |arg| {
                        dynamic.insert_boxed(self.boxed(frame, field_type, arg)?);
                        Ok(())
                    })?;
                    if !found {
                        return Err(CallError::MissingElement { index });
                    }
                }
                dynamic.set_represented_type(type_info);
                Box::new(dynamic)
            }
            Some(TypeInfo::Tuple(info)) => {
                let mut dynamic = DynamicTuple::default();
                for (index, field) in info.iter().enumerate() {
                    let field_type = element_index(schema, *field.ty())?;
                    let found = table.with_index(index, &mut |arg| {
                        dynamic.insert_boxed(self.boxed(frame, field_type, arg)?);
                        Ok(())
                    })?;
                    if !found {
                        return Err(CallError::MissingElement { index });
                    }
                }
                dynamic.set_represented_type(type_info);
                Box::new(dynamic)
            }
            _ => return Err(self.mismatch(type_index, Arg::Table(table))),
        })
    }
}

/// The type index of a container's element (or key) type.
fn element_index(schema: &Schema, element: Type) -> Result<TypeIndex, CallError> {
    schema
        .type_index_of(element.id())
        .ok_or(CallError::NoTypeTable(element.path()))
}

/// Whether `value` is of the concrete type of `type_index`, which lists, maps and sets take without converting
/// (they panic on a stand-in they can't convert).
fn is_concrete(schema: &Schema, type_index: TypeIndex, value: &dyn PartialReflect) -> bool {
    value.try_as_reflect().is_some_and(|value| {
        Some(<dyn Any>::type_id(value.as_any())) == table_type_id(schema, type_index)
    })
}

/// A pointer to `value`, checked to be of the concrete type of `type_index`. Taken from its `dyn Any`, whose type id
/// can't differ from what it points to (unlike a `Reflect` impl's `as_any`, which may hand out a field).
fn concrete_mut<'a>(
    schema: &Schema,
    type_index: TypeIndex,
    value: &'a mut dyn PartialReflect,
) -> Result<PtrMut<'a>, CallError> {
    let table_type_id = table_type_id(schema, type_index);
    value
        .try_as_reflect_mut()
        .map(Reflect::as_any_mut)
        .filter(|any| Some(<dyn Any>::type_id(&**any)) == table_type_id)
        .map(PtrMut::from)
        .ok_or(ReferenceError::from(PlaceError::NotConcrete(type_index)).into())
}

/// The Rust type of `type_index`'s table.
fn table_type_id(schema: &Schema, type_index: TypeIndex) -> Option<TypeId> {
    schema
        .type_table(type_index)
        .and_then(|table| table.backing.type_id())
}

/// Runs `write` with the value `reference` reaches, of `type_index`, by reflection, its root write-claimed meanwhile.
fn write_reflected(
    frame: &Frame<'_>,
    reference: &Reference,
    type_index: TypeIndex,
    write: impl FnOnce(&mut dyn PartialReflect) -> Result<(), CallError>,
) -> Result<(), CallError> {
    let reflect_from_ptr = reflect_from_ptr(frame.schema()?, type_index)?;
    with_target(frame, reference, |target| {
        // SAFETY: the target is of the type `reflect_from_ptr` is for, written for the closure only
        let target = unsafe { &mut *reflect_from_ptr(target.as_ptr().cast()) };
        write(target.as_partial_reflect_mut())
    })
}

/// Pops a list down to `length`. `None` if not a list.
fn truncate(target: &mut dyn PartialReflect, length: usize) -> Option<()> {
    let ReflectMut::List(list) = target.reflect_mut() else {
        return None;
    };
    while list.len() > length {
        list.pop();
    }
    Some(())
}

/// The element at `index` of a list.
fn slot(target: &mut dyn PartialReflect, index: usize) -> Option<&mut dyn PartialReflect> {
    match target.reflect_mut() {
        ReflectMut::List(list) => list.get_mut(index),
        _ => None,
    }
}

/// Appends a value of the list's concrete element type. `None` if not a list.
fn push(target: &mut dyn PartialReflect, value: Box<dyn PartialReflect>) -> Option<()> {
    match target.reflect_mut() {
        ReflectMut::List(list) => {
            list.push(value);
            Some(())
        }
        _ => None,
    }
}

/// Runs `read` with the value `reference` reaches, as reflection, its root read-claimed meanwhile.
pub fn with_reflect<O>(
    frame: &Frame<'_>,
    reference: &Reference,
    read: impl FnOnce(&dyn PartialReflect) -> Result<O, CallError>,
) -> Result<O, CallError> {
    let (world, schema) = (frame.world()?, frame.schema()?);
    let (base, place) = (reference.base(), reference.place());
    let reflect_from_ptr = reflect_from_ptr(schema, place.end_type())?;
    world
        .with_read_access(base, || {
            // SAFETY: read-claimed for the closure, the place starts at the root's type; the value is of the type
            // `reflect_from_ptr` is for, only read
            let value = unsafe {
                let end = place
                    .walk(schema, base.ptr(world)?)
                    .map_err(ReferenceError::from)?;
                &*reflect_from_ptr(end.as_ptr().cast_mut().cast())
            };
            read(value.as_partial_reflect())
        })
        .map_err(|_| ReferenceError::CannotClaim { write: false })?
}

/// Runs `write` with the value `reference` reaches, as reflection, its root write-claimed meanwhile.
pub fn with_reflect_mut<O>(
    frame: &Frame<'_>,
    reference: &Reference,
    write: impl FnOnce(&mut dyn PartialReflect) -> Result<O, CallError>,
) -> Result<O, CallError> {
    let schema = frame.schema()?;
    let reflect_from_ptr = reflect_from_ptr(schema, reference.place().end_type())?;
    let mut output = None;
    with_target(frame, reference, |target| {
        // SAFETY: the target is of the type `reflect_from_ptr` is for, written for the closure only
        let target = unsafe { &mut *reflect_from_ptr(target.as_ptr().cast()) };
        output = Some(write(target.as_partial_reflect_mut())?);
        Ok(())
    })?;
    output.ok_or(CallError::NoWorld)
}

/// The value `reference` reaches, read into an owned value (a clone, or a dynamic copy for types that can't be
/// cloned).
pub fn copied_value(
    frame: &Frame<'_>,
    reference: &Reference,
) -> Result<Box<dyn PartialReflect>, CallError> {
    with_reflect(frame, reference, |value| {
        value
            .reflect_clone()
            .map(|value| value.into_partial_reflect())
            .or_else(|_| value.to_dynamic())
            .map_err(|error| CallError::Custom(Box::new(error)))
    })
}

/// Runs `write` with a pointer to the place `reference` reaches, its root write-claimed meanwhile.
fn with_target(
    frame: &Frame<'_>,
    reference: &Reference,
    write: impl FnOnce(PtrMut<'_>) -> Result<(), CallError>,
) -> Result<(), CallError> {
    let (world, schema) = (frame.world()?, frame.schema()?);
    let base = reference.base();
    world
        .with_write_access(base, || {
            // SAFETY: write-claimed for the closure, the place starts at the root's type
            let target = unsafe {
                reference
                    .place()
                    .walk_mut(schema, base.ptr_mut(world)?)
                    .map_err(ReferenceError::from)?
            };
            write(target)
        })
        .map_err(|_| ReferenceError::CannotClaim { write: true })?
}

/// Whether `error` is the walk through `Some[0]` of an option of `option_type` finding `None`.
fn is_none(error: &PlaceError, option_type: TypeIndex) -> bool {
    matches!(error, PlaceError::VariantNotActive { type_index, .. } if *type_index == option_type)
}

/// The cast from a pointer to a value of `type_index` to reflection.
fn reflect_from_ptr(
    schema: &Schema,
    type_index: TypeIndex,
) -> Result<fn(*mut ()) -> *mut dyn Reflect, CallError> {
    match schema.type_table(type_index).map(|table| table.backing) {
        Some(Backing::Rust {
            reflect_from_ptr, ..
        }) => Ok(reflect_from_ptr),
        Some(_) => Err(ReferenceError::from(PlaceError::NoReflectFromPtr(type_index)).into()),
        None => Err(ReferenceError::from(PlaceError::NotInSchema(type_index)).into()),
    }
}

/// The value `source` reaches, read into an owned value, its root read-claimed meanwhile only.
fn copied(
    frame: &Frame<'_>,
    source: ReferenceArg<'_>,
) -> Result<Box<dyn PartialReflect>, CallError> {
    let (world, schema) = (frame.world()?, frame.schema()?);
    let (base, place) = (source.root(), source.place());
    let reflect_from_ptr = reflect_from_ptr(schema, place.end_type())?;
    world
        .with_read_access(base, || {
            // SAFETY: read-claimed for the closure, the place starts at the root's type (`ReferenceArg::new`'s
            // contract); the value is of the type `reflect_from_ptr` is for, only read
            let value = unsafe {
                let end = place
                    .walk(schema, base.ptr(world)?)
                    .map_err(ReferenceError::from)?;
                &*reflect_from_ptr(end.as_ptr().cast_mut().cast())
            };
            value
                .reflect_clone()
                .map(|value| value.into_partial_reflect())
                .or_else(|_| value.as_partial_reflect().to_dynamic())
                .map_err(|error| CallError::Custom(Box::new(error)))
        })
        .map_err(|_| ReferenceError::CannotClaim { write: false })?
}
