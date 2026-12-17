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
use bevy_mod_scripting_schema::{Backing, MemberKey, PlaceError, Schema, SchemaId, TypeIndex};
use bevy_reflect::{
    PartialReflect, Reflect, TypeInfo, TypeRegistry,
    array::DynamicArray,
    enums::{DynamicEnum, DynamicVariant, VariantInfo},
    list::DynamicList,
    map::{DynamicMap, Map},
    set::{DynamicSet, Set},
    tuple::DynamicTuple,
};
use std::{any::TypeId, borrow::Cow, collections::HashMap, ffi::OsString, path::PathBuf};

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
}

/// The typed conversions of a value type, see [`ReprRegistry::register_value`].
#[derive(Clone, Copy)]
pub struct ValueRepr {
    read: unsafe fn(Ptr<'_>, &mut dyn Sink, &Frame<'_>) -> Result<(), CallError>,
    write: unsafe fn(&Frame<'_>, &Reference, Arg<'_>) -> Result<(), CallError>,
    boxed: fn(Arg<'_>, &Frame<'_>) -> Result<Box<dyn PartialReflect>, CallError>,
}

impl ValueRepr {
    fn of<T>() -> Self
    where
        T: FromArg<Resolved = ()> + IntoSink<Resolved = ()> + PartialReflect + Clone,
    {
        Self {
            read: read_value::<T>,
            write: write_value::<T>,
            boxed: boxed_value::<T>,
        }
    }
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
unsafe fn write_value<T: FromArg<Resolved = ()>>(
    frame: &Frame<'_>,
    reference: &Reference,
    arg: Arg<'_>,
) -> Result<(), CallError> {
    // SAFETY: `()` is what `T` resolves to whatever the schema
    let converted = unsafe { T::from_arg(arg, (), frame) }?;
    with_target(frame, reference, |target| {
        // SAFETY: the caller's guarantee
        *unsafe { target.deref_mut::<T>() } = converted;
        Ok(())
    })
}

fn boxed_value<T: FromArg<Resolved = ()> + PartialReflect>(
    arg: Arg<'_>,
    frame: &Frame<'_>,
) -> Result<Box<dyn PartialReflect>, CallError> {
    // SAFETY: `()` is what `T` resolves to whatever the schema
    Ok(Box::new(unsafe { T::from_arg(arg, (), frame) }?))
}

/// The value types, built into [`Reprs`] for a schema. By default the numbers, `bool`, `char`, `()` and the text
/// types (`String`, `Cow<'static, str>`, `PathBuf`, `OsString`).
pub struct ReprRegistry {
    values: HashMap<TypeId, ValueRepr>,
}

impl Default for ReprRegistry {
    fn default() -> Self {
        let mut registry = Self {
            values: HashMap::new(),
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
    /// Makes `T`, and `Option<T>`, value types: copied out of and into places by their conversions.
    pub fn register_value<T>(&mut self) -> &mut Self
    where
        T: FromArg<Resolved = ()> + IntoSink<Resolved = ()> + Reflect + Clone,
        Option<T>: Reflect,
    {
        self.values.insert(TypeId::of::<T>(), ValueRepr::of::<T>());
        self.values
            .insert(TypeId::of::<Option<T>>(), ValueRepr::of::<Option<T>>());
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
            ScriptRepr::Reference => {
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
                    ScriptRepr::Reference => {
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

    /// Writes `value` into the place `reference` reaches: value types through their conversion, the others through
    /// reflection, `value` read into an owned value first (so `t.a = t.b` on one root doesn't conflict).
    pub fn set(
        &self,
        frame: &Frame<'_>,
        reference: &Reference,
        value: Arg<'_>,
    ) -> Result<(), CallError> {
        self.check_schema(frame)?;
        let end_type = reference.place().end_type();
        if let ScriptRepr::Value(repr) = self.repr(end_type) {
            // SAFETY: the reference ends at the value type
            return unsafe { (repr.write)(frame, reference, value) };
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

    /// `arg` as an owned value of `type_index`, to apply by reflection.
    fn boxed(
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
            (ScriptRepr::Reference, Arg::Reference(source)) => copied(frame, source),
            (ScriptRepr::Reference, Arg::Table(table)) => {
                self.built_from_table(frame, type_index, table)
            }
            (ScriptRepr::Reference, arg) => Err(self.mismatch(type_index, arg)),
        }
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
        let type_index_of = |type_id: TypeId, type_path: &'static str| {
            schema
                .type_index_of(type_id)
                .ok_or(CallError::NoTypeTable(type_path))
        };
        let sequence = |element: TypeIndex| {
            let mut elements = Vec::with_capacity(table.len());
            for index in 0..table.len() {
                table.with_index(index, &mut |arg| {
                    elements.push(self.boxed(frame, element, arg)?);
                    Ok(())
                })?;
            }
            Ok::<_, CallError>(elements)
        };
        let type_info = self.type_info(type_index);
        Ok(match type_info {
            Some(TypeInfo::List(list)) => {
                let item = list.item_ty();
                let mut dynamic = DynamicList::default();
                for element in sequence(type_index_of(item.id(), item.path())?)? {
                    dynamic.push_box(element);
                }
                dynamic.set_represented_type(type_info);
                Box::new(dynamic)
            }
            Some(TypeInfo::Array(array)) => {
                let item = array.item_ty();
                let elements = sequence(type_index_of(item.id(), item.path())?)?;
                let mut dynamic = DynamicArray::new(elements.into_boxed_slice());
                dynamic.set_represented_type(type_info);
                Box::new(dynamic)
            }
            Some(TypeInfo::Set(set)) => {
                let item = set.value_ty();
                let mut dynamic = DynamicSet::default();
                for element in sequence(type_index_of(item.id(), item.path())?)? {
                    dynamic.insert_boxed(element);
                }
                dynamic.set_represented_type(type_info);
                Box::new(dynamic)
            }
            Some(TypeInfo::Map(map)) => {
                let (key, value) = (map.key_ty(), map.value_ty());
                let (key_type, value_type) = (
                    type_index_of(key.id(), key.path())?,
                    type_index_of(value.id(), value.path())?,
                );
                let mut dynamic = DynamicMap::default();
                table.for_each(&mut |key, value| {
                    dynamic.insert_boxed(
                        self.boxed(frame, key_type, key)?,
                        self.boxed(frame, value_type, value)?,
                    );
                    Ok(())
                })?;
                dynamic.set_represented_type(type_info);
                Box::new(dynamic)
            }
            _ => return Err(self.mismatch(type_index, Arg::Table(table))),
        })
    }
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
