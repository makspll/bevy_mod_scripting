//! Parameters and results reached through references: [`R`] reads in place, [`M`] writes in place, [`V`] copies,
//! [`ReflectReference`] keeps the reference itself.
//!
//! Named this way not to clash with bevy's `Ref` and `Mut`.

use crate::{
    Arg, Args, CallAccess, CallParam, Frame, FromArg, InteropError, IntoSink, ReferenceArg,
    ScriptTypeDescriptor, Sink,
};
use bevy_mod_scripting_reference::{
    ReferenceError, ReflectAllocationId, ReflectBase, ReflectReference,
};
use bevy_mod_scripting_schema::{Place, Schema, TypeIndex};
use bevy_mod_scripting_world::CallScope;
use bevy_reflect::{FromReflect, Typed};
use std::ops::{Deref, DerefMut};

/// A value read in place, borrowed for the call: the access is claimed in the call's [`CallScope`], and released when
/// the call returns.
pub struct R<'s, T>(pub &'s T);

/// A value written in place, see [`R`]. Components and resources are marked changed.
pub struct M<'s, T>(pub &'s mut T);

/// A value copied out of a reference; returned, it's allocated for the script, which gets a reference to it.
pub struct V<T>(pub T);

impl<T> Deref for R<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.0
    }
}

impl<T> Deref for M<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.0
    }
}

impl<T> DerefMut for M<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        self.0
    }
}

impl<T> V<T> {
    /// The value.
    pub fn into_inner(self) -> T {
        self.0
    }
}

impl<T> From<T> for V<T> {
    fn from(value: T) -> Self {
        V(value)
    }
}

impl<T> Deref for V<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> DerefMut for V<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

/// The type index of `T`, or [`InteropError::NoTypeTable`].
fn type_index_of<T: 'static>(schema: &Schema) -> Result<TypeIndex, InteropError> {
    Ok(bevy_mod_scripting_reference::type_index_of::<T>(schema)?)
}

/// The root and place of a reference argument reaching a value of `type_index`. The place starts at the root's type,
/// as [`ReferenceArg::new`] requires.
fn reference_arg<'a, T>(
    arg: Arg<'a>,
    type_index: TypeIndex,
) -> Result<(&'a ReflectBase, &'a Place), InteropError> {
    let Arg::Reference(reference) = arg else {
        return Err(InteropError::mismatch::<T>(arg.kind()));
    };
    let (base, place) = (reference.root(), reference.place());
    if place.end_type() != type_index {
        return Err(ReferenceError::TypeDiffers {
            expected: type_index,
            received: place.end_type(),
        }
        .into());
    }
    Ok((base, place))
}

/// Reads the reference argument at `position` as a pointer to the value of `type_index` it reaches, its root claimed
/// in `scope`, for writing if `write`. A unit variant of the enum reaches its constant value in the schema, for reading
/// only.
fn reach<T: 'static>(
    args: &dyn Args,
    position: &mut usize,
    expected: usize,
    type_index: TypeIndex,
    frame: &Frame<'_>,
    scope: Option<&CallScope<'_>>,
    write: bool,
) -> Result<*mut T, InteropError> {
    let index = *position;
    *position += 1;
    let received = args.len();
    if index >= received {
        return Err(InteropError::ArgumentCount { expected, received });
    }
    let scope = scope.ok_or(InteropError::NoWorld)?;
    let schema = frame.schema()?;
    let mut reached = None;
    args.with_arg(index, &mut |arg| {
        // a unit variant of the enum (`Shape.Empty`) is read in place from the schema: constant, so unclaimed
        if let Arg::Variant(enum_index, variant_index) = arg
            && enum_index == type_index
        {
            if write {
                return Err(InteropError::Message(
                    "a unit variant is a constant, it can't be taken mutably: take `R<T>` or `V<T>`"
                        .into(),
                ));
            }
            let unit = schema
                .type_table(type_index)
                .and_then(|table| table.unit_value(variant_index))
                .and_then(|unit| unit.as_any().downcast_ref::<T>())
                .ok_or(InteropError::mismatch::<T>(arg.kind()))?;
            reached = Some(std::ptr::from_ref(unit).cast_mut());
            return Ok(());
        }
        let (base, place) = reference_arg::<T>(arg, type_index)?;
        let claimed = match write {
            true => scope.claim_write_access(base),
            false => scope.claim_read_access(base),
        };
        if !claimed {
            return Err(ReferenceError::CannotClaim { write }.into());
        }
        let world = scope.world();
        // SAFETY: the root is claimed until the scope ends, the place starts at the root's type
        let pointer = unsafe {
            match write {
                true => base.ptr_mut(&world).and_then(|root| {
                    Ok(place
                        .walk_to_pointer_mut(schema, root)
                        .map_err(ReferenceError::from)?
                        .as_ptr())
                }),
                false => base.ptr(&world).and_then(|root| {
                    Ok(place
                        .walk_to_pointer(schema, root)
                        .map_err(ReferenceError::from)?
                        .as_ptr()
                        .cast_mut())
                }),
            }
        };
        match pointer {
            Ok(pointer) => {
                reached = Some(pointer.cast::<T>());
                Ok(())
            }
            Err(error) => {
                // SAFETY: the claim just made, nothing was borrowed under it
                unsafe { scope.release_latest_claim() };
                Err(error.into())
            }
        }
    })?;
    reached.ok_or(InteropError::ArgumentCount { expected, received })
}

impl<T: Typed> CallParam for R<'_, T> {
    type Item<'s> = R<'s, T>;
    type Resolved = TypeIndex;

    unsafe fn resolve(schema: &Schema, access: &mut CallAccess) -> Result<TypeIndex, InteropError> {
        access.scoped();
        type_index_of::<T>(schema)
    }

    unsafe fn from_args<'s>(
        args: &dyn Args,
        position: &mut usize,
        expected: usize,
        type_index: TypeIndex,
        frame: &'s Frame<'s>,
        scope: Option<&'s CallScope<'_>>,
    ) -> Result<R<'s, T>, InteropError> {
        let pointer = reach::<T>(args, position, expected, type_index, frame, scope, false)?;
        // SAFETY: a value of `T` (the place ends at its type index), read-claimed for as long as the scope, or a
        // constant unit variant, never written, owned by the schema the frame borrows
        Ok(R(unsafe { &*pointer }))
    }

    fn script_type() -> Option<ScriptTypeDescriptor> {
        Some(ScriptTypeDescriptor::Ref(T::type_info()))
    }
}

impl<T: Typed> CallParam for M<'_, T> {
    type Item<'s> = M<'s, T>;
    type Resolved = TypeIndex;

    unsafe fn resolve(schema: &Schema, access: &mut CallAccess) -> Result<TypeIndex, InteropError> {
        access.scoped();
        type_index_of::<T>(schema)
    }

    unsafe fn from_args<'s>(
        args: &dyn Args,
        position: &mut usize,
        expected: usize,
        type_index: TypeIndex,
        frame: &'s Frame<'s>,
        scope: Option<&'s CallScope<'_>>,
    ) -> Result<M<'s, T>, InteropError> {
        let pointer = reach::<T>(args, position, expected, type_index, frame, scope, true)?;
        // SAFETY: as for `R`, write-claimed, so no other reference to it exists
        Ok(M(unsafe { &mut *pointer }))
    }

    fn script_type() -> Option<ScriptTypeDescriptor> {
        Some(ScriptTypeDescriptor::Mut(T::type_info()))
    }
}

/// Whether the argument at `index` is `nil` or missing, read as `None` by optional references and unions.
pub(crate) fn is_nil(args: &dyn Args, index: usize) -> Result<bool, InteropError> {
    if index >= args.len() {
        return Ok(true);
    }
    let mut nil = false;
    args.with_arg(index, &mut |arg| {
        nil = matches!(arg, Arg::Unit);
        Ok(())
    })?;
    Ok(nil)
}

/// An optional reference: `nil` or a missing argument is `None`, anything else reads as the reference. Only references
/// at the top of a parameter borrow (their access is declared per parameter), an `Option` around one still is.
macro_rules! impl_optional_reference {
    ($reference:ident, $descriptor:ident) => {
        impl<T: Typed> CallParam for Option<$reference<'_, T>> {
            type Item<'s> = Option<$reference<'s, T>>;
            type Resolved = TypeIndex;

            unsafe fn resolve(
                schema: &Schema,
                access: &mut CallAccess,
            ) -> Result<TypeIndex, InteropError> {
                // SAFETY: the caller's guarantee
                unsafe { <$reference<'_, T> as CallParam>::resolve(schema, access) }
            }

            unsafe fn from_args<'s>(
                args: &dyn Args,
                position: &mut usize,
                expected: usize,
                type_index: TypeIndex,
                frame: &'s Frame<'s>,
                scope: Option<&'s CallScope<'_>>,
            ) -> Result<Self::Item<'s>, InteropError> {
                if is_nil(args, *position)? {
                    *position += 1;
                    return Ok(None);
                }
                // SAFETY: the caller's guarantee
                unsafe {
                    <$reference<'_, T> as CallParam>::from_args(
                        args, position, expected, type_index, frame, scope,
                    )
                }
                .map(Some)
            }

            fn script_type() -> Option<ScriptTypeDescriptor> {
                Some(ScriptTypeDescriptor::Option(Box::new(
                    ScriptTypeDescriptor::$descriptor(T::type_info()),
                )))
            }
        }
    };
}

impl_optional_reference!(R, Ref);
impl_optional_reference!(M, Mut);

/// Copies the value out, under a read claim held only while copying.
impl<T: FromReflect + Typed> FromArg for V<T> {
    type Resolved = TypeIndex;

    unsafe fn resolve(schema: &Schema) -> Result<TypeIndex, InteropError> {
        type_index_of::<T>(schema)
    }

    unsafe fn from_arg(
        arg: Arg<'_>,
        type_index: TypeIndex,
        frame: &Frame<'_>,
    ) -> Result<Self, InteropError> {
        // a unit variant of the enum is its value, i.e. `Shape.Empty`, copied from the schema's constant
        if let Arg::Variant(enum_index, variant_index) = arg
            && enum_index == type_index
        {
            return frame
                .schema()?
                .type_table(type_index)
                .and_then(|table| table.unit_value(variant_index))
                .and_then(|unit| T::from_reflect(unit.as_partial_reflect()))
                .map(V)
                .ok_or(InteropError::mismatch::<T>(arg.kind()));
        }
        let (base, place) = reference_arg::<T>(arg, type_index)?;
        let world = frame.world()?;
        let schema = frame.schema()?;
        let value = world
            .with_read_access(base, || {
                // SAFETY: read-claimed for the closure, the place starts at the root's type and ends at `T`
                let end = unsafe { place.walk_to_pointer(schema, base.ptr(world)?) };
                let value = unsafe { end.map_err(ReferenceError::from)?.deref::<T>() };
                T::from_reflect(value).ok_or(InteropError::mismatch::<T>(arg.kind()))
            })
            .map_err(|_| ReferenceError::CannotClaim { write: false })??;
        Ok(V(value))
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Val(T::type_info())
    }
}

impl<T: FromReflect + Typed> IntoSink for V<T> {
    type Resolved = TypeIndex;

    unsafe fn resolve(schema: &Schema) -> Result<TypeIndex, InteropError> {
        type_index_of::<T>(schema)
    }

    unsafe fn into_sink(
        self,
        type_index: TypeIndex,
        sink: &mut dyn Sink,
        frame: &Frame<'_>,
    ) -> Result<(), InteropError> {
        let place = Place::root(frame.schema()?, type_index);
        let base = ReflectBase::Owned(ReflectAllocationId::new(self.0));
        // SAFETY: the allocation holds a `T`, the type at `type_index` in the frame's schema (the caller's guarantee)
        sink.reference(unsafe { ReflectReference::new(base, place) });
        Ok(())
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Val(T::type_info())
    }
}

impl<'a> Arg<'a> {
    /// A reference argument from a kept [`ReflectReference`].
    pub fn reference(reference: &'a ReflectReference) -> Self {
        // SAFETY: the place starts at the root's type, an invariant of `ReflectReference`
        Arg::Reference(unsafe { ReferenceArg::new(reference.base(), reference.place()) })
    }
}

/// Any reference, its root and place cloned.
impl FromArg for ReflectReference {
    crate::nothing_to_resolve!();

    unsafe fn from_arg(arg: Arg<'_>, _: (), _: &Frame<'_>) -> Result<Self, InteropError> {
        let Arg::Reference(reference) = arg else {
            return Err(InteropError::mismatch::<Self>(arg.kind()));
        };
        // SAFETY: the argument's place starts at its root's type, as `ReferenceArg::new` requires
        Ok(unsafe { ReflectReference::new(reference.root().clone(), reference.place().clone()) })
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Reference
    }
}

/// As its type's repr says, as indexing gives it: a value for value types (i.e. the `usize` a `pop` returns), else the
/// reference itself.
impl IntoSink for ReflectReference {
    crate::nothing_to_resolve!();

    unsafe fn into_sink(
        self,
        _: (),
        sink: &mut dyn Sink,
        frame: &Frame<'_>,
    ) -> Result<(), InteropError> {
        match frame.reprs() {
            Ok(reprs) => reprs.get(frame, &self, sink),
            Err(_) => {
                sink.reference(self);
                Ok(())
            }
        }
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Any
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::{Callable, Injected, IntoCallable, ListSink, MapSink, ReprRegistry};
    use bevy_asset::{Asset, Assets, ReflectAsset};
    use bevy_ecs::{
        component::Component,
        reflect::{AppTypeRegistry, ReflectComponent, ReflectResource},
        resource::Resource,
        world::World,
    };
    use bevy_mod_scripting_schema::{
        MemberKey, PlaceError, sources::reflection::insert_registered_types,
    };
    use bevy_mod_scripting_world::{WorldAccessGuard, WorldGuard};
    use bevy_reflect::Reflect;
    use std::any::TypeId;
    use std::{any::Any, cell::RefCell, collections::BTreeMap, rc::Rc, sync::Arc};

    #[derive(Asset, Reflect)]
    #[reflect(Asset)]
    struct Level {
        gravity: f32,
    }

    #[derive(Resource, Reflect, Default)]
    #[reflect(Resource)]
    struct Difficulty {
        scale: f32,
    }

    #[derive(Component, Reflect, Clone, Debug, PartialEq)]
    #[reflect(Component)]
    struct Health {
        current: f32,
        max: f32,
    }

    #[derive(Component, Reflect, Default)]
    #[reflect(Component)]
    struct Loadout {
        cap: Option<f32>,
        bonus: Option<Bonus>,
        base: Bonus,
        history: Vec<f32>,
        nested: Option<Option<f32>>,
        array: [f32; 2],
        bonuses: Vec<Bonus>,
        pair: [Bonus; 2],
        by_level: BTreeMap<u32, f32>,
        by_slot: Vec<BTreeMap<Slot, f32>>,
    }

    /// Doesn't reflect `Hash`, which dynamic maps need of their keys
    #[derive(Reflect, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
    struct Slot(u32);

    #[derive(Reflect, Clone, Debug, Default, PartialEq)]
    struct Bonus {
        amount: f32,
    }

    /// Keeps what a call returned.
    #[derive(Default)]
    struct Returned {
        nil: bool,
        float: Option<f64>,
        reference: Option<ReflectReference>,
    }

    impl Sink for Returned {
        fn unit(&mut self) {
            self.nil = true;
        }
        fn bool(&mut self, _: bool) {}
        fn integer(&mut self, _: i64) {}
        fn float(&mut self, value: f64) {
            self.float = Some(value);
        }
        fn str(&mut self, _: &str) {}
        fn reference(&mut self, reference: ReflectReference) {
            self.reference = Some(reference);
        }
        fn type_index(&mut self, _: TypeIndex) {}
        fn variant(&mut self, _: TypeIndex, _: u32) {}
        fn function(&mut self, _: Arc<dyn Callable>) {}
        fn list(
            &mut self,
            _: usize,
            _: &mut dyn FnMut(&mut dyn ListSink) -> Result<(), InteropError>,
        ) -> Result<(), InteropError> {
            Ok(())
        }
        fn map(
            &mut self,
            _: usize,
            _: &mut dyn FnMut(&mut dyn MapSink) -> Result<(), InteropError>,
        ) -> Result<(), InteropError> {
            Ok(())
        }
    }

    #[test]
    fn references_read_write_and_allocate_through_calls() {
        let mut world = World::new();
        let registry = world.get_resource_or_init::<AppTypeRegistry>().0.clone();
        registry.write().register::<Health>();
        registry.write().register::<Difficulty>();
        registry.write().register::<Level>();
        registry.write().register::<Loadout>();
        // as `init_asset` does, before the schema is built
        world.init_resource::<Assets<Level>>();
        let level = world
            .resource_mut::<Assets<Level>>()
            .add(Level { gravity: 9.8 });
        let mut schema = Schema::default();
        assert!(insert_registered_types(&mut schema, &registry.read(), &mut world).is_empty());
        let health_type = schema.type_index_of(TypeId::of::<Health>()).unwrap();
        // registered while building the schema, the id kept in the table
        let component_id = world.register_component::<Health>();
        assert_eq!(
            schema.type_table(health_type).unwrap().component_id(),
            Some(component_id)
        );
        world.insert_resource(Difficulty { scale: 2.0 });
        let entity = world
            .spawn((
                Health {
                    current: 1.0,
                    max: 10.0,
                },
                Loadout {
                    base: Bonus { amount: 1.0 },
                    ..Default::default()
                },
            ))
            .id();
        let without_health = world.spawn_empty().id();
        let reprs = ReprRegistry::default().build(&schema, &registry.read());

        let heal = (|mut health: M<Health>, amount: f32| health.current += amount).into_callable();
        // optional: `nil` or no argument is `None`
        let current = (|current: Option<R<f32>>| current.map(|current| *current)).into_callable();
        let current_or = (|current: Option<crate::Union<R<f32>, f32>>| {
            current.map(|current| {
                current
                    .into_left()
                    .map_or_else(|value| value, |current| *current)
            })
        })
        .into_callable();
        let doubled = (|health: V<Health>| {
            V(Health {
                current: health.current * 2.0,
                max: health.max,
            })
        })
        .into_callable();
        let both = (|_: M<Health>, _: R<Health>| ()).into_callable();
        let or_default = (|option: V<Option<f32>>| option.unwrap_or(-1.0)).into_callable();
        let is_none = (|option: R<Option<f32>>| *option).into_callable();
        let take = (|mut option: M<Option<f32>>| option.take()).into_callable();
        // injected anywhere, resources declared and claimed once per call
        let scaled = (|amount: f32, difficulty: Injected<R<Difficulty>>| amount * difficulty.scale)
            .into_callable();
        let harden = (|mut difficulty: Injected<M<Difficulty>>,
                       world: WorldGuard,
                       by: f32,
                       schema: &Schema| {
            assert!(schema.type_index_of(TypeId::of::<Difficulty>()).is_some());
            assert!(world.is_exclusive());
            difficulty.scale += by;
        })
        .into_callable();
        let write_twice = (|_: M<f32>, _: Injected<M<Difficulty>>| ()).into_callable();
        // the left kind claims `Health`, then fails: its claim is released for the write after it
        let fallback = (|either: crate::Union<R<Health>, ReflectReference>,
                         mut health: M<Health>| {
            assert!(either.into_left().is_err());
            health.max += 1.0;
        })
        .into_callable();
        let neither = (|_: crate::Union<R<Health>, f32>| ()).into_callable();
        for function in [
            &fallback,
            &neither,
            &heal,
            &current,
            &current_or,
            &doubled,
            &both,
            &or_default,
            &is_none,
            &take,
            &scaled,
            &harden,
            &write_twice,
        ] {
            function.resolve(&schema).unwrap();
        }
        let clashing =
            (|_: Injected<R<Difficulty>>, _: Injected<M<Difficulty>>| ()).into_callable();
        assert!(matches!(
            clashing.resolve(&schema),
            Err(InteropError::CannotClaim { write: true, .. })
        ));

        let current_symbol = schema.symbols().symbol_of("current").unwrap();
        let cache = std::array::from_fn(|_| Rc::new(RefCell::new(())) as Rc<RefCell<dyn Any>>);
        WorldAccessGuard::with_static_guard(&mut world, cache, |guard| {
            // the safe constructors take the root's type from `T`
            let whole = ReflectReference::component::<Health>(entity, &schema).unwrap();
            assert!(
                matches!(whole.base(), ReflectBase::Component(e, id) if *e == entity && *id == component_id)
            );
            assert_eq!(whole.place().root_type(), health_type);
            let mut current_field = whole.clone();
            current_field
                .field(&schema, MemberKey::Name(current_symbol))
                .unwrap();
            assert!(ReflectReference::resource::<AppTypeRegistry>(&schema).is_err());

            // SAFETY: the schema was built from this world, the functions resolved against it
            let frame = unsafe { Frame::new(Some(guard.clone()), Some(&schema)) };
            let call = |function: &Arc<dyn Callable>, frame: &Frame<'_>, args: &[Arg<'_>]| {
                let mut returned = Returned::default();
                function.call(frame, &args, &mut returned).map(|_| returned)
            };

            // written in place, then read through a field place
            call(&heal, &frame, &[Arg::reference(&whole), Arg::Float(2.0)]).unwrap();
            let read = call(&current, &frame, &[Arg::reference(&current_field)]).unwrap();
            assert_eq!(read.float, Some(3.0));
            assert!(call(&current, &frame, &[Arg::Unit]).unwrap().nil);
            assert!(call(&current, &frame, &[]).unwrap().nil);
            // an optional union: either kind, or `nil`/missing
            let read = call(&current_or, &frame, &[Arg::reference(&current_field)]).unwrap();
            assert_eq!(read.float, Some(3.0));
            let read = call(&current_or, &frame, &[Arg::Float(4.0)]).unwrap();
            assert_eq!(read.float, Some(4.0));
            assert!(call(&current_or, &frame, &[Arg::Unit]).unwrap().nil);
            assert!(call(&current_or, &frame, &[]).unwrap().nil);
            let missing = ReflectReference::component::<Health>(without_health, &schema).unwrap();
            call(
                &fallback,
                &frame,
                &[Arg::reference(&missing), Arg::reference(&whole)],
            )
            .unwrap();
            // a missing argument is missing for both kinds
            assert!(matches!(
                call(&neither, &frame, &[]),
                Err(InteropError::ArgumentCount {
                    expected: 1,
                    received: 0
                })
            ));
            // neither kind converts: both errors
            let neither = call(&neither, &frame, &[Arg::Bool(true)])
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default();
            assert!(neither.contains("neither kind"), "{neither}");

            // resources are components too: their ids are in their tables
            let mut scale = ReflectReference::resource::<Difficulty>(&schema).unwrap();
            let scale_symbol = schema.symbols().symbol_of("scale").unwrap();
            scale.field(&schema, MemberKey::Name(scale_symbol)).unwrap();
            let read = call(&current, &frame, &[Arg::reference(&scale)]).unwrap();
            assert_eq!(read.float, Some(2.0));
            let read = call(&scaled, &frame, &[Arg::Float(3.0)]).unwrap();
            assert_eq!(read.float, Some(6.0));
            call(&harden, &frame, &[Arg::Float(1.0)]).unwrap();
            let read = call(&scaled, &frame, &[Arg::Float(3.0)]).unwrap();
            assert_eq!(read.float, Some(9.0));
            // injected parameters aren't counted as arguments
            assert!(matches!(
                call(&harden, &frame, &[]),
                Err(InteropError::ArgumentCount {
                    expected: 1,
                    received: 0
                })
            ));
            // the declared write is claimed first, so the reference into the same resource can't be
            let conflict = call(&write_twice, &frame, &[Arg::reference(&scale)]);
            assert!(matches!(
                conflict,
                Err(InteropError::Argument { position: 0, error })
                    if matches!(*error, InteropError::Reference(ReferenceError::CannotClaim { write: true }))
            ));
            // SAFETY: as above
            let no_world = unsafe { Frame::new(None, Some(&schema)) };
            assert!(matches!(
                call(&scaled, &no_world, &[Arg::Float(3.0)]),
                Err(InteropError::NoWorld)
            ));

            // assets too, by the id of their `Assets<T>` kept on their table
            let level_handle = level.clone().untyped();
            let asset_type = level_handle.type_id();
            // SAFETY: the handle is to assets of `asset_type`
            let mut gravity =
                unsafe { ReflectReference::asset_by_id(level_handle, asset_type, &schema) }
                    .unwrap();
            let gravity_symbol = schema.symbols().symbol_of("gravity").unwrap();
            gravity
                .field(&schema, MemberKey::Name(gravity_symbol))
                .unwrap();
            let read = call(&current, &frame, &[Arg::reference(&gravity)]).unwrap();
            assert_eq!(read.float, Some(f64::from(9.8f32)));

            // copied out, returned as an allocation, which is read in place like the component
            let allocated = call(&doubled, &frame, &[Arg::reference(&whole)])
                .unwrap()
                .reference
                .unwrap();
            assert!(matches!(allocated.base(), ReflectBase::Owned(_)));
            let mut allocated_current = allocated.clone();
            allocated_current
                .field(&schema, MemberKey::Name(current_symbol))
                .unwrap();
            let read = call(&current, &frame, &[Arg::reference(&allocated_current)]).unwrap();
            assert_eq!(read.float, Some(6.0));
            // a unit variant is the value of its enum, `Option.None`; others need their fields
            let option = schema.type_index_of(TypeId::of::<Option<f32>>()).unwrap();
            let read = call(&or_default, &frame, &[Arg::Variant(option, 0)]).unwrap();
            assert_eq!(read.float, Some(-1.0));
            assert!(call(&or_default, &frame, &[Arg::Variant(option, 1)]).is_err());
            // borrowed in place from the schema's constant, never mutably
            assert!(
                call(&is_none, &frame, &[Arg::Variant(option, 0)])
                    .unwrap()
                    .nil
            );
            assert!(call(&is_none, &frame, &[Arg::Variant(option, 1)]).is_err());
            assert!(call(&take, &frame, &[Arg::Variant(option, 0)]).is_err());
            let mut boxed = ReflectReference::allocated_boxed(
                Box::new(Health {
                    current: 7.0,
                    max: 7.0,
                }),
                &schema,
            )
            .unwrap();
            boxed
                .field(&schema, MemberKey::Name(current_symbol))
                .unwrap();
            let read = call(&current, &frame, &[Arg::reference(&boxed)]).unwrap();
            assert_eq!(read.float, Some(7.0));

            // the same root written and read in one call conflicts; the claims are released after it
            let conflict = call(
                &both,
                &frame,
                &[Arg::reference(&whole), Arg::reference(&whole)],
            );
            assert!(matches!(
                conflict,
                Err(InteropError::Argument { position: 1, error })
                    if matches!(*error, InteropError::Reference(ReferenceError::CannotClaim { write: false }))
            ));
            assert!(call(&heal, &frame, &[Arg::reference(&whole), Arg::Float(1.0)]).is_ok());

            // a reference to another type, or a call without the schema, is refused
            let mismatch = call(&current, &frame, &[Arg::reference(&whole)]);
            assert!(matches!(
                mismatch,
                Err(InteropError::Argument { position: 0, .. })
            ));
            // SAFETY: as above
            let no_schema = unsafe { Frame::new(Some(guard.clone()), None) };
            assert!(matches!(
                call(&current, &no_schema, &[Arg::reference(&current_field)]),
                Err(InteropError::NoSchema)
            ));

            // fields read and written in place: values copied, options `nil` or their inner value, the rest references
            let field = |reference: &ReflectReference, name: &str| {
                let mut reference = reference.clone();
                let symbol = schema.symbols().symbol_of(name).unwrap();
                reference.field(&schema, MemberKey::Name(symbol)).unwrap();
                reference
            };
            let get = |reference: &ReflectReference| {
                let mut returned = Returned::default();
                reprs
                    .get(&frame, reference, &mut returned)
                    .map(|_| returned)
            };
            assert_eq!(get(&current_field).unwrap().float, Some(4.0));
            let max = field(&whole, "max");
            reprs.set(&frame, &max, Arg::Integer(12)).unwrap();
            assert_eq!(get(&max).unwrap().float, Some(12.0));
            assert!(matches!(
                reprs.set(&frame, &max, Arg::Str("x")),
                Err(InteropError::Mismatch { .. })
            ));

            // another schema's indices mean other types: functions, reprs and places refuse it
            let other = Schema::default();
            // SAFETY: the other schema has no component ids
            let other_frame = unsafe { Frame::new(Some(guard.clone()), Some(&other)) };
            assert!(matches!(
                current.resolve(&other),
                Err(InteropError::OtherSchema)
            ));
            assert!(matches!(
                call(&current, &other_frame, &[Arg::reference(&current_field)]),
                Err(InteropError::OtherSchema)
            ));
            assert!(matches!(
                reprs.set(&other_frame, &max, Arg::Integer(1)),
                Err(InteropError::OtherSchema)
            ));
            assert!(matches!(
                max.clone().field(&other, MemberKey::Index(0)),
                Err(PlaceError::OtherSchema)
            ));

            let loadout = ReflectReference::component::<Loadout>(entity, &schema).unwrap();
            let cap = field(&loadout, "cap");
            assert!(get(&cap).unwrap().nil);
            let nested = field(&loadout, "nested");
            assert!(get(&nested).unwrap().nil);
            reprs.set(&frame, &nested, Arg::Float(5.0)).unwrap();
            assert_eq!(get(&nested).unwrap().float, Some(5.0));
            reprs.set(&frame, &cap, Arg::Float(3.0)).unwrap();
            assert_eq!(get(&cap).unwrap().float, Some(3.0));

            // a struct copied from the same root into an option, then read through `Some[0]`
            let base = field(&loadout, "base");
            assert!(get(&base).unwrap().reference.is_some());
            let bonus = field(&loadout, "bonus");
            assert!(get(&bonus).unwrap().nil);
            reprs.set(&frame, &bonus, Arg::reference(&base)).unwrap();
            let inner = get(&bonus).unwrap().reference.unwrap();
            assert_eq!(get(&field(&inner, "amount")).unwrap().float, Some(1.0));
            reprs.set(&frame, &bonus, Arg::Unit).unwrap();
            assert!(get(&bonus).unwrap().nil);

            // containers from tables: `Vec<f32>` by its conversion, the others element by element
            let table = crate::test::Table {
                sequence: &[Arg::Float(1.0), Arg::Integer(2)],
                entries: &[],
            };
            for name in ["history", "array"] {
                reprs
                    .set(&frame, &field(&loadout, name), Arg::Table(&table))
                    .unwrap();
            }
            let short = crate::test::Table {
                sequence: &[Arg::Float(1.0)],
                entries: &[],
            };
            assert!(matches!(
                reprs.set(&frame, &field(&loadout, "array"), Arg::Table(&short)),
                Err(InteropError::Mismatch { .. })
            ));
            let copies = crate::test::Table {
                sequence: &[Arg::reference(&base), Arg::reference(&base)],
                entries: &[],
            };
            let bonuses = field(&loadout, "bonuses");
            reprs.set(&frame, &bonuses, Arg::Table(&copies)).unwrap();
            reprs.set(&frame, &bonuses, Arg::Table(&copies)).unwrap();
            reprs
                .set(&frame, &field(&loadout, "pair"), Arg::Table(&copies))
                .unwrap();
            let levels = crate::test::Table {
                sequence: &[],
                entries: &[(Arg::Integer(3), Arg::Float(1.5))],
            };
            reprs
                .set(&frame, &field(&loadout, "by_level"), Arg::Table(&levels))
                .unwrap();
            // a nested map is built dynamically, which needs keys reflecting `Hash`: an error, not a panic
            let slot = ReflectReference::allocated_boxed(Box::new(Slot(1)), &schema).unwrap();
            let slots = crate::test::Table {
                sequence: &[],
                entries: &[(Arg::reference(&slot), Arg::Float(1.0))],
            };
            let list = crate::test::Table {
                sequence: &[Arg::Table(&slots)],
                entries: &[],
            };
            let nested_map = field(&loadout, "by_slot");
            assert!(reprs.set(&frame, &nested_map, Arg::Table(&list)).is_err());
        });
        let health = world.get::<Health>(entity).unwrap();
        assert_eq!((health.current, health.max), (4.0, 12.0));
        let loadout = world.get::<Loadout>(entity).unwrap();
        assert_eq!(
            (loadout.cap, &loadout.bonus, &loadout.history, loadout.array),
            (Some(3.0), &None, &vec![1.0, 2.0], [1.0, 2.0])
        );
        assert_eq!(loadout.bonuses, vec![Bonus { amount: 1.0 }; 2]);
        assert_eq!(loadout.pair, [Bonus { amount: 1.0 }, Bonus { amount: 1.0 }]);
        assert_eq!(loadout.by_level, BTreeMap::from([(3, 1.5)]));
    }
}
