//! Parameters and results reached through references: [`R`] reads in place, [`M`] writes in place, [`V`] copies,
//! [`Reference`] keeps the reference itself.
//!
//! Named this way not to clash with bevy's `Ref` and `Mut`.

use crate::{
    Arg, Args, CallAccess, CallError, CallParam, Frame, FromArg, IntoSink, ReferenceArg,
    ScriptTypeDescriptor, Sink,
};
use bevy_mod_scripting_reference::{Reference, ReferenceError, ReflectAllocationId, ReflectBase};
use bevy_mod_scripting_schema::{Place, Schema, TypeIndex};
use bevy_mod_scripting_world::CallScope;
use bevy_reflect::{FromReflect, Typed};
use std::{
    any::TypeId,
    ops::{Deref, DerefMut},
};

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

/// The type index of `T`, or [`CallError::NoTypeTable`].
fn type_index_of<T: 'static>(schema: &Schema) -> Result<TypeIndex, CallError> {
    schema
        .type_index_of(TypeId::of::<T>())
        .ok_or(CallError::NoTypeTable(std::any::type_name::<T>()))
}

/// The root and place of a reference argument reaching a value of `type_index`. The place starts at the root's type,
/// as [`ReferenceArg::new`] requires.
fn reference_arg<'a, T>(
    arg: Arg<'a>,
    type_index: TypeIndex,
) -> Result<(&'a ReflectBase, &'a Place), CallError> {
    let Arg::Reference(reference) = arg else {
        return Err(CallError::mismatch::<T>(arg.kind()));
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
/// in `scope`, for writing if `write`.
fn reach<T>(
    args: &dyn Args,
    position: &mut usize,
    expected: usize,
    type_index: TypeIndex,
    frame: &Frame<'_>,
    scope: Option<&CallScope<'_>>,
    write: bool,
) -> Result<*mut T, CallError> {
    let index = *position;
    *position += 1;
    let received = args.len();
    if index >= received {
        return Err(CallError::ArgumentCount { expected, received });
    }
    let scope = scope.ok_or(CallError::NoWorld)?;
    let schema = frame.schema()?;
    let mut reached = None;
    args.with_arg(index, &mut |arg| {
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
                true => place
                    .walk_mut(schema, base.ptr_mut(&world)?)
                    .map_err(ReferenceError::from)?
                    .as_ptr(),
                false => place
                    .walk(schema, base.ptr(&world)?)
                    .map_err(ReferenceError::from)?
                    .as_ptr()
                    .cast_mut(),
            }
        };
        reached = Some(pointer.cast::<T>());
        Ok(())
    })
    .map_err(|error| CallError::Argument {
        position: index,
        error: Box::new(error),
    })?;
    reached.ok_or(CallError::ArgumentCount { expected, received })
}

impl<T: Typed> CallParam for R<'_, T> {
    type Item<'s> = R<'s, T>;
    type Resolved = TypeIndex;

    unsafe fn resolve(schema: &Schema, access: &mut CallAccess) -> Result<TypeIndex, CallError> {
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
    ) -> Result<R<'s, T>, CallError> {
        let pointer = reach::<T>(args, position, expected, type_index, frame, scope, false)?;
        // SAFETY: a value of `T` (the place ends at its type index), read-claimed for as long as the scope
        Ok(R(unsafe { &*pointer }))
    }

    fn script_type() -> Option<ScriptTypeDescriptor> {
        Some(ScriptTypeDescriptor::Ref(T::type_info()))
    }
}

impl<T: Typed> CallParam for M<'_, T> {
    type Item<'s> = M<'s, T>;
    type Resolved = TypeIndex;

    unsafe fn resolve(schema: &Schema, access: &mut CallAccess) -> Result<TypeIndex, CallError> {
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
    ) -> Result<M<'s, T>, CallError> {
        let pointer = reach::<T>(args, position, expected, type_index, frame, scope, true)?;
        // SAFETY: as for `R`, write-claimed, so no other reference to it exists
        Ok(M(unsafe { &mut *pointer }))
    }

    fn script_type() -> Option<ScriptTypeDescriptor> {
        Some(ScriptTypeDescriptor::Mut(T::type_info()))
    }
}

/// Copies the value out, under a read claim held only while copying.
impl<T: FromReflect + Typed> FromArg for V<T> {
    type Resolved = TypeIndex;

    unsafe fn resolve(schema: &Schema) -> Result<TypeIndex, CallError> {
        type_index_of::<T>(schema)
    }

    unsafe fn from_arg(
        arg: Arg<'_>,
        type_index: TypeIndex,
        frame: &Frame<'_>,
    ) -> Result<Self, CallError> {
        let (base, place) = reference_arg::<T>(arg, type_index)?;
        let world = frame.world()?;
        let schema = frame.schema()?;
        let value = world
            .with_read_access(base, || {
                // SAFETY: read-claimed for the closure, the place starts at the root's type and ends at `T`
                let end = unsafe { place.walk(schema, base.ptr(world)?) };
                let value = unsafe { end.map_err(ReferenceError::from)?.deref::<T>() };
                T::from_reflect(value).ok_or(CallError::mismatch::<T>(arg.kind()))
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

    unsafe fn resolve(schema: &Schema) -> Result<TypeIndex, CallError> {
        type_index_of::<T>(schema)
    }

    unsafe fn into_sink(
        self,
        type_index: TypeIndex,
        sink: &mut dyn Sink,
        _: &Frame<'_>,
    ) -> Result<(), CallError> {
        let base = ReflectBase::Owned(ReflectAllocationId::new(self.0));
        // SAFETY: the allocation holds a `T`, the type at `type_index`
        sink.reference(unsafe { Reference::new(base, Place::root(type_index)) });
        Ok(())
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Val(T::type_info())
    }
}

impl<'a> Arg<'a> {
    /// A reference argument from a kept [`Reference`].
    pub fn reference(reference: &'a Reference) -> Self {
        // SAFETY: the place starts at the root's type, an invariant of `Reference`
        Arg::Reference(unsafe { ReferenceArg::new(reference.base(), reference.place()) })
    }
}

/// Any reference, its root and place cloned.
impl FromArg for Reference {
    type Resolved = ();

    unsafe fn resolve(_: &Schema) -> Result<(), CallError> {
        Ok(())
    }

    unsafe fn from_arg(arg: Arg<'_>, _: (), _: &Frame<'_>) -> Result<Self, CallError> {
        let Arg::Reference(reference) = arg else {
            return Err(CallError::mismatch::<Self>(arg.kind()));
        };
        // SAFETY: the argument's place starts at its root's type, as `ReferenceArg::new` requires
        Ok(unsafe { Reference::new(reference.root().clone(), reference.place().clone()) })
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Reference
    }
}

impl IntoSink for Reference {
    type Resolved = ();

    unsafe fn resolve(_: &Schema) -> Result<(), CallError> {
        Ok(())
    }

    unsafe fn into_sink(self, _: (), sink: &mut dyn Sink, _: &Frame<'_>) -> Result<(), CallError> {
        sink.reference(self);
        Ok(())
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Reference
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::{Callable, Injected, IntoCallable, ListSink, MapSink};
    use bevy_asset::{Asset, Assets, ReflectAsset};
    use bevy_ecs::{
        component::Component,
        reflect::{AppTypeRegistry, ReflectComponent, ReflectResource},
        resource::Resource,
        world::World,
    };
    use bevy_mod_scripting_schema::{MemberKey, sources::reflection::insert_registered_types};
    use bevy_mod_scripting_world::{WorldAccessGuard, WorldGuard};
    use bevy_reflect::Reflect;
    use std::{any::Any, cell::RefCell, rc::Rc, sync::Arc};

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

    /// Keeps what a call returned.
    #[derive(Default)]
    struct Returned {
        float: Option<f64>,
        reference: Option<Reference>,
    }

    impl Sink for Returned {
        fn unit(&mut self) {}
        fn bool(&mut self, _: bool) {}
        fn integer(&mut self, _: i64) {}
        fn float(&mut self, value: f64) {
            self.float = Some(value);
        }
        fn str(&mut self, _: &str) {}
        fn reference(&mut self, reference: Reference) {
            self.reference = Some(reference);
        }
        fn type_index(&mut self, _: TypeIndex) {}
        fn function(&mut self, _: Arc<dyn Callable>) {}
        fn list(
            &mut self,
            _: usize,
            _: &mut dyn FnMut(&mut dyn ListSink) -> Result<(), CallError>,
        ) -> Result<(), CallError> {
            Ok(())
        }
        fn map(
            &mut self,
            _: usize,
            _: &mut dyn FnMut(&mut dyn MapSink) -> Result<(), CallError>,
        ) -> Result<(), CallError> {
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
            schema.type_table(health_type).unwrap().component_id,
            Some(component_id)
        );
        world.insert_resource(Difficulty { scale: 2.0 });
        let entity = world
            .spawn(Health {
                current: 1.0,
                max: 10.0,
            })
            .id();

        let heal = (|mut health: M<Health>, amount: f32| health.current += amount).into_callable();
        let current = (|current: R<f32>| *current).into_callable();
        let doubled = (|health: V<Health>| {
            V(Health {
                current: health.current * 2.0,
                max: health.max,
            })
        })
        .into_callable();
        let both = (|_: M<Health>, _: R<Health>| ()).into_callable();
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
        for function in [
            &heal,
            &current,
            &doubled,
            &both,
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
            Err(CallError::CannotClaim { write: true, .. })
        ));

        let current_symbol = schema.symbols().symbol_of("current").unwrap();
        let cache = std::array::from_fn(|_| Rc::new(RefCell::new(())) as Rc<RefCell<dyn Any>>);
        WorldAccessGuard::with_static_guard(&mut world, cache, |guard| {
            // the safe constructors take the root's type from `T`
            let whole = Reference::component::<Health>(entity, &schema).unwrap();
            assert!(
                matches!(whole.base(), ReflectBase::Component(e, id) if *e == entity && *id == component_id)
            );
            assert_eq!(whole.place().root_type(), health_type);
            let mut current_field = whole.clone();
            current_field
                .field(&schema, MemberKey::Name(current_symbol))
                .unwrap();
            assert!(Reference::resource::<AppTypeRegistry>(&schema).is_err());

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

            // resources are components too: their ids are in their tables
            let mut scale = Reference::resource::<Difficulty>(&schema).unwrap();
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
                Err(CallError::ArgumentCount {
                    expected: 1,
                    received: 0
                })
            ));
            // the declared write is claimed first, so the reference into the same resource can't be
            let conflict = call(&write_twice, &frame, &[Arg::reference(&scale)]);
            assert!(matches!(
                conflict,
                Err(CallError::Argument { position: 0, error })
                    if matches!(*error, CallError::Reference(ReferenceError::CannotClaim { write: true }))
            ));
            // SAFETY: as above
            let no_world = unsafe { Frame::new(None, Some(&schema)) };
            assert!(matches!(
                call(&scaled, &no_world, &[Arg::Float(3.0)]),
                Err(CallError::NoWorld)
            ));

            // assets too, by the id of their `Assets<T>` kept on their table
            let mut gravity = Reference::asset(level.clone(), &schema).unwrap();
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
            let mut boxed = Reference::allocated_boxed(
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
                Err(CallError::Argument { position: 1, error })
                    if matches!(*error, CallError::Reference(ReferenceError::CannotClaim { write: false }))
            ));
            assert!(call(&heal, &frame, &[Arg::reference(&whole), Arg::Float(1.0)]).is_ok());

            // a reference to another type, or a call without the schema, is refused
            let mismatch = call(&current, &frame, &[Arg::reference(&whole)]);
            assert!(matches!(
                mismatch,
                Err(CallError::Argument { position: 0, .. })
            ));
            // SAFETY: as above
            let no_schema = unsafe { Frame::new(Some(guard.clone()), None) };
            assert!(matches!(
                call(&current, &no_schema, &[Arg::reference(&current_field)]),
                Err(CallError::NoSchema)
            ));
        });
        assert_eq!(world.get::<Health>(entity).unwrap().current, 4.0);
    }
}
