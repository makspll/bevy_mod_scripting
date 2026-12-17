//! Parameters of typed functions: one argument each, the [`Rest`] of them, or values injected by the call
//! ([`WorldGuard`], [`Schema`], [`Injected`] resources).

use crate::{Args, CallAccess, CallError, Frame, FromArg, M, R, ScriptTypeDescriptor};
use bevy_ecs::{component::ComponentId, resource::Resource};
use bevy_mod_scripting_reference::{ReferenceError, ReflectBase};
use bevy_mod_scripting_schema::Schema;
use bevy_mod_scripting_world::{CallScope, WorldGuard};
use std::{
    any::TypeId,
    ops::{Deref, DerefMut},
};

/// A parameter of a typed function: one argument, the [`Rest`] of them, or a value injected by the call.
///
/// A parameter may borrow from the world (i.e. a reference to a component): its [`Self::Item`] then lives as long as
/// the call's [`CallScope`], whose claims are released when the call returns.
pub trait CallParam {
    /// What the function receives, borrowing from the call scope for `'s`
    type Item<'s>;

    /// What the parameter needs from the schema, resolved once when the registry is frozen.
    type Resolved: Copy + Send + Sync + 'static;

    /// Resolves [`Self::Resolved`], declaring into `access` what the parameter claims on every call.
    ///
    /// # Safety
    /// The result is only used with frames carrying `schema`.
    unsafe fn resolve(
        schema: &Schema,
        access: &mut CallAccess,
    ) -> Result<Self::Resolved, CallError>;

    /// Reads the parameter from `args` at `position`, moving `position` past what it read. `expected` is the
    /// function's argument count, for errors. `scope` is given when the frame has a world.
    ///
    /// # Safety
    /// `resolved` came from [`Self::resolve`] against the frame's schema, and if `scope` is given, the access declared
    /// in that `resolve` is claimed in it.
    unsafe fn from_args<'s>(
        args: &dyn Args,
        position: &mut usize,
        expected: usize,
        resolved: Self::Resolved,
        frame: &'s Frame<'s>,
        scope: Option<&'s CallScope<'_>>,
    ) -> Result<Self::Item<'s>, CallError>;

    /// How scripts pass the parameter, `None` if the call injects it.
    fn script_type() -> Option<ScriptTypeDescriptor>;
}

/// One argument. Missing, it takes [`FromArg::missing`] (`None` for options).
impl<T: FromArg> CallParam for T {
    type Item<'s> = T;
    type Resolved = T::Resolved;

    unsafe fn resolve(schema: &Schema, _: &mut CallAccess) -> Result<Self::Resolved, CallError> {
        // SAFETY: the caller's guarantee
        unsafe { <T as FromArg>::resolve(schema) }
    }

    unsafe fn from_args(
        args: &dyn Args,
        position: &mut usize,
        expected: usize,
        resolved: Self::Resolved,
        frame: &Frame<'_>,
        _: Option<&CallScope<'_>>,
    ) -> Result<T, CallError> {
        let index = *position;
        *position += 1;
        let received = args.len();
        if index < received {
            // SAFETY: the caller's guarantee
            unsafe { args.get::<T>(index, resolved, frame) }.map_err(|error| CallError::Argument {
                position: index,
                error: Box::new(error),
            })
        } else {
            T::missing().ok_or(CallError::ArgumentCount { expected, received })
        }
    }

    fn script_type() -> Option<ScriptTypeDescriptor> {
        Some(<T as FromArg>::script_type())
    }
}

/// The remaining arguments, each converted to `T`. Only valid as the last parameter.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rest<T>(pub Vec<T>);

impl<T: FromArg> CallParam for Rest<T> {
    type Item<'s> = Rest<T>;
    type Resolved = T::Resolved;

    unsafe fn resolve(schema: &Schema, _: &mut CallAccess) -> Result<Self::Resolved, CallError> {
        // SAFETY: the caller's guarantee
        unsafe { <T as FromArg>::resolve(schema) }
    }

    unsafe fn from_args(
        args: &dyn Args,
        position: &mut usize,
        _: usize,
        resolved: Self::Resolved,
        frame: &Frame<'_>,
        _: Option<&CallScope<'_>>,
    ) -> Result<Self, CallError> {
        let start = *position;
        *position = args.len().max(start);
        (start..*position)
            .map(|index| {
                // SAFETY: the caller's guarantee
                unsafe { args.get::<T>(index, resolved, frame) }.map_err(|error| {
                    CallError::Argument {
                        position: index,
                        error: Box::new(error),
                    }
                })
            })
            .collect::<Result<_, _>>()
            .map(Rest)
    }

    fn script_type() -> Option<ScriptTypeDescriptor> {
        Some(ScriptTypeDescriptor::Rest(Box::new(
            <T as FromArg>::script_type(),
        )))
    }
}

/// The world. Declares nothing: what it accesses is claimed as it goes.
impl CallParam for WorldGuard<'_> {
    type Item<'s> = WorldGuard<'s>;
    type Resolved = ();

    unsafe fn resolve(_: &Schema, _: &mut CallAccess) -> Result<(), CallError> {
        Ok(())
    }

    unsafe fn from_args<'s>(
        _: &dyn Args,
        _: &mut usize,
        _: usize,
        _: (),
        frame: &'s Frame<'s>,
        _: Option<&'s CallScope<'_>>,
    ) -> Result<WorldGuard<'s>, CallError> {
        frame.world().cloned()
    }

    fn script_type() -> Option<ScriptTypeDescriptor> {
        None
    }
}

/// The schema the call's references are walked with.
impl CallParam for &Schema {
    type Item<'s> = &'s Schema;
    type Resolved = ();

    unsafe fn resolve(_: &Schema, _: &mut CallAccess) -> Result<(), CallError> {
        Ok(())
    }

    unsafe fn from_args<'s>(
        _: &dyn Args,
        _: &mut usize,
        _: usize,
        _: (),
        frame: &'s Frame<'s>,
        _: Option<&'s CallScope<'_>>,
    ) -> Result<&'s Schema, CallError> {
        frame.schema()
    }

    fn script_type() -> Option<ScriptTypeDescriptor> {
        None
    }
}

/// A borrow found by the call rather than passed by the script: `Injected<R<T>>` reads the resource `T`,
/// `Injected<M<T>>` writes it (marking it changed). Its access is declared, and claimed once when the call starts.
pub struct Injected<P>(pub P);

impl<P: Deref> Deref for Injected<P> {
    type Target = P::Target;
    fn deref(&self) -> &P::Target {
        &self.0
    }
}

impl<P: DerefMut> DerefMut for Injected<P> {
    fn deref_mut(&mut self) -> &mut P::Target {
        &mut self.0
    }
}

/// The resource id of `T`, kept on its type table.
fn resource_id<T: Resource>(schema: &Schema) -> Result<ComponentId, CallError> {
    let type_name = std::any::type_name::<T>();
    let type_index = schema
        .type_index_of(TypeId::of::<T>())
        .ok_or(CallError::NoTypeTable(type_name))?;
    schema
        .type_table(type_index)
        .and_then(|table| table.component_id)
        .ok_or(ReferenceError::Unregistered(type_name).into())
}

impl<T: Resource> CallParam for Injected<R<'_, T>> {
    type Item<'s> = Injected<R<'s, T>>;
    type Resolved = ComponentId;

    unsafe fn resolve(schema: &Schema, access: &mut CallAccess) -> Result<ComponentId, CallError> {
        let component_id = resource_id::<T>(schema)?;
        access.read(component_id)?;
        Ok(component_id)
    }

    unsafe fn from_args<'s>(
        _: &dyn Args,
        _: &mut usize,
        _: usize,
        component_id: ComponentId,
        frame: &'s Frame<'s>,
        scope: Option<&'s CallScope<'_>>,
    ) -> Result<Injected<R<'s, T>>, CallError> {
        // the id is the frame schema's only if the frame has one: the call checks it against the resolution
        frame.schema()?;
        let world = scope.ok_or(CallError::NoWorld)?.world();
        // SAFETY: read access to the resource is claimed in the scope when the call starts, for 's
        let resource = unsafe { ReflectBase::Resource(component_id).ptr(&world)? };
        // SAFETY: the resource of `component_id` is a `T`
        Ok(Injected(R(unsafe { resource.deref::<T>() })))
    }

    fn script_type() -> Option<ScriptTypeDescriptor> {
        None
    }
}

impl<T: Resource> CallParam for Injected<M<'_, T>> {
    type Item<'s> = Injected<M<'s, T>>;
    type Resolved = ComponentId;

    unsafe fn resolve(schema: &Schema, access: &mut CallAccess) -> Result<ComponentId, CallError> {
        let component_id = resource_id::<T>(schema)?;
        access.write(component_id)?;
        Ok(component_id)
    }

    unsafe fn from_args<'s>(
        _: &dyn Args,
        _: &mut usize,
        _: usize,
        component_id: ComponentId,
        frame: &'s Frame<'s>,
        scope: Option<&'s CallScope<'_>>,
    ) -> Result<Injected<M<'s, T>>, CallError> {
        // the id is the frame schema's only if the frame has one: the call checks it against the resolution
        frame.schema()?;
        let world = scope.ok_or(CallError::NoWorld)?.world();
        // SAFETY: write access to the resource is claimed in the scope when the call starts, for 's
        let resource = unsafe { ReflectBase::Resource(component_id).ptr_mut(&world)? };
        // SAFETY: the resource of `component_id` is a `T`
        Ok(Injected(M(unsafe { resource.deref_mut::<T>() })))
    }

    fn script_type() -> Option<ScriptTypeDescriptor> {
        None
    }
}
