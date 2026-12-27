//! Parameters of typed functions: one argument each, the [`Rest`] of them, or values injected by the call
//! ([`WorldGuard`], [`Schema`], [`Injected`] resources).

use crate::{
    Arg, Args, CallAccess, Frame, FromArg, InteropError, IntoSink, M, R, ScriptTypeDescriptor,
    Sink, reference::is_nil,
};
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
    ) -> Result<Self::Resolved, InteropError>;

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
    ) -> Result<Self::Item<'s>, InteropError>;

    /// How scripts pass the parameter, `None` if the call injects it.
    fn script_type() -> Option<ScriptTypeDescriptor>;
}

/// One argument. Missing, it takes [`FromArg::missing`] (`None` for options).
impl<T: FromArg> CallParam for T {
    type Item<'s> = T;
    type Resolved = T::Resolved;

    unsafe fn resolve(schema: &Schema, _: &mut CallAccess) -> Result<Self::Resolved, InteropError> {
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
    ) -> Result<T, InteropError> {
        let index = *position;
        *position += 1;
        let received = args.len();
        if index < received {
            // SAFETY: the caller's guarantee
            unsafe { args.get::<T>(index, resolved, frame) }
        } else {
            T::missing().ok_or(InteropError::ArgumentCount { expected, received })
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

    unsafe fn resolve(schema: &Schema, _: &mut CallAccess) -> Result<Self::Resolved, InteropError> {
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
    ) -> Result<Self, InteropError> {
        let start = *position;
        *position = args.len().max(start);
        (start..*position)
            .map(|index| {
                // SAFETY: the caller's guarantee
                unsafe { args.get::<T>(index, resolved, frame) }.map_err(|error| {
                    InteropError::Argument {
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

/// A value of either of two kinds: `T1` if it converts, else `T2`. Unlike a [`Union`] parameter it nests (in an
/// `Option`, a `Vec`, a field) and is returned, as its kinds are values, not borrows.
#[derive(Clone, Debug)]
pub struct UnionV<T1, T2>(Result<T1, T2>);

impl<T1, T2> UnionV<T1, T2> {
    /// The left kind.
    pub fn new_left(value: T1) -> Self {
        UnionV(Ok(value))
    }

    /// The right kind.
    pub fn new_right(value: T2) -> Self {
        UnionV(Err(value))
    }

    /// Whether it's the left kind.
    pub fn is_left(&self) -> bool {
        self.0.is_ok()
    }

    /// Whether it's the right kind.
    pub fn is_right(&self) -> bool {
        self.0.is_err()
    }

    /// The left kind, or else the right one.
    pub fn into_left(self) -> Result<T1, T2> {
        self.0
    }

    /// The right kind, or else the left one.
    pub fn into_right(self) -> Result<T2, T1> {
        match self.0 {
            Ok(left) => Err(left),
            Err(right) => Ok(right),
        }
    }

    /// Maps either kind.
    pub fn map_both<U1, U2>(
        self,
        left: impl FnOnce(T1) -> U1,
        right: impl FnOnce(T2) -> U2,
    ) -> UnionV<U1, U2> {
        UnionV(self.0.map(left).map_err(right))
    }
}

impl<T1: FromArg, T2: FromArg> FromArg for UnionV<T1, T2> {
    type Resolved = (T1::Resolved, T2::Resolved);

    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, InteropError> {
        // SAFETY: the caller's guarantee
        unsafe { Ok((T1::resolve(schema)?, T2::resolve(schema)?)) }
    }

    unsafe fn from_arg(
        arg: Arg<'_>,
        resolved: Self::Resolved,
        frame: &Frame<'_>,
    ) -> Result<Self, InteropError> {
        // SAFETY: the caller's guarantee, for both
        unsafe {
            match T1::from_arg(arg, resolved.0, frame) {
                Ok(left) => Ok(UnionV(Ok(left))),
                Err(left) => T2::from_arg(arg, resolved.1, frame)
                    .map(|right| UnionV(Err(right)))
                    .map_err(|right| neither(left, right)),
            }
        }
    }

    fn missing() -> Option<Self> {
        T1::missing()
            .map(|left| UnionV(Ok(left)))
            .or_else(|| T2::missing().map(|right| UnionV(Err(right))))
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Union(vec![T1::script_type(), T2::script_type()])
    }
}

fn neither(left: InteropError, right: InteropError) -> InteropError {
    // both arms read the same position: if it's missing for one, it's missing
    if let InteropError::ArgumentCount { .. } = right {
        return right;
    }
    InteropError::message(format!(
        "neither kind of the union converts: {left}; {right}"
    ))
}

/// A parameter of either of two kinds, which may borrow from the world: `Union<R<Quat>, R<Vec3>>` reads either in
/// place. Each kind reads the same argument, the left first.
///
/// A parameter of its own: it can't be nested (in an `Option`, a `Vec`, a `TypeOf`), as a borrow isn't a
/// [`FromArg`]. Nested, or returned, take a [`UnionV`] of values.
///
/// ```rust,ignore
/// fn mul(q: R<Quat>, rhs: Union<R<Quat>, R<Vec3>>) -> UnionV<V<Quat>, V<Vec3>> {
///     match rhs.into_left() {
///         Ok(other) => UnionV::new_left(V(*q * *other)),
///         Err(v) => UnionV::new_right(V(*q * *v)),
///     }
/// }
/// ```
pub struct Union<T1, T2>(pub UnionV<T1, T2>);

impl<T1, T2> Union<T1, T2> {
    /// The union.
    pub fn into_union(self) -> UnionV<T1, T2> {
        self.0
    }

    /// The left kind, or else the right one.
    pub fn into_left(self) -> Result<T1, T2> {
        self.0.into_left()
    }

    /// The right kind, or else the left one.
    pub fn into_right(self) -> Result<T2, T1> {
        self.0.into_right()
    }
}

impl<T1: CallParam, T2: CallParam> CallParam for Union<T1, T2> {
    type Item<'s> = Union<T1::Item<'s>, T2::Item<'s>>;
    type Resolved = (T1::Resolved, T2::Resolved);

    unsafe fn resolve(
        schema: &Schema,
        access: &mut CallAccess,
    ) -> Result<Self::Resolved, InteropError> {
        // SAFETY: the caller's guarantee
        unsafe { Ok((T1::resolve(schema, access)?, T2::resolve(schema, access)?)) }
    }

    unsafe fn from_args<'s>(
        args: &dyn Args,
        position: &mut usize,
        expected: usize,
        resolved: Self::Resolved,
        frame: &'s Frame<'s>,
        scope: Option<&'s CallScope<'_>>,
    ) -> Result<Self::Item<'s>, InteropError> {
        let start = *position;
        // SAFETY: the caller's guarantee, for both
        unsafe {
            match T1::from_args(args, position, expected, resolved.0, frame, scope) {
                Ok(left) => Ok(Union(UnionV(Ok(left)))),
                Err(left) => {
                    *position = start;
                    T2::from_args(args, position, expected, resolved.1, frame, scope)
                        .map(|right| Union(UnionV(Err(right))))
                        .map_err(|right| neither(left, right))
                }
            }
        }
    }

    fn script_type() -> Option<ScriptTypeDescriptor> {
        Some(ScriptTypeDescriptor::Union(
            [T1::script_type(), T2::script_type()]
                .into_iter()
                .flatten()
                .collect(),
        ))
    }
}

/// An optional [`Union`]: `nil` or a missing argument is `None`, anything else reads as the union. Hand-written like
/// `Option<R<T>>`: a blanket `Option<P: CallParam>` would overlap the one every [`FromArg`] gets.
impl<T1: CallParam, T2: CallParam> CallParam for Option<Union<T1, T2>> {
    type Item<'s> = Option<Union<T1::Item<'s>, T2::Item<'s>>>;
    type Resolved = (T1::Resolved, T2::Resolved);

    unsafe fn resolve(
        schema: &Schema,
        access: &mut CallAccess,
    ) -> Result<Self::Resolved, InteropError> {
        // SAFETY: the caller's guarantee
        unsafe { <Union<T1, T2> as CallParam>::resolve(schema, access) }
    }

    unsafe fn from_args<'s>(
        args: &dyn Args,
        position: &mut usize,
        expected: usize,
        resolved: Self::Resolved,
        frame: &'s Frame<'s>,
        scope: Option<&'s CallScope<'_>>,
    ) -> Result<Self::Item<'s>, InteropError> {
        if is_nil(args, *position)? {
            *position += 1;
            return Ok(None);
        }
        // SAFETY: the caller's guarantee
        unsafe {
            <Union<T1, T2> as CallParam>::from_args(
                args, position, expected, resolved, frame, scope,
            )
        }
        .map(Some)
    }

    fn script_type() -> Option<ScriptTypeDescriptor> {
        <Union<T1, T2> as CallParam>::script_type()
            .map(|union| ScriptTypeDescriptor::Option(Box::new(union)))
    }
}

impl<T1: IntoSink, T2: IntoSink> IntoSink for UnionV<T1, T2> {
    type Resolved = (T1::Resolved, T2::Resolved);

    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, InteropError> {
        // SAFETY: the caller's guarantee
        unsafe { Ok((T1::resolve(schema)?, T2::resolve(schema)?)) }
    }

    unsafe fn into_sink(
        self,
        resolved: Self::Resolved,
        sink: &mut dyn Sink,
        frame: &Frame<'_>,
    ) -> Result<(), InteropError> {
        // SAFETY: the caller's guarantee
        unsafe {
            match self.0 {
                Ok(left) => left.into_sink(resolved.0, sink, frame),
                Err(right) => right.into_sink(resolved.1, sink, frame),
            }
        }
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Union(vec![T1::script_type(), T2::script_type()])
    }
}

/// The world. Declares nothing: what it accesses is claimed as it goes.
impl CallParam for WorldGuard<'_> {
    type Item<'s> = WorldGuard<'s>;
    type Resolved = ();

    unsafe fn resolve(_: &Schema, _: &mut CallAccess) -> Result<(), InteropError> {
        Ok(())
    }

    unsafe fn from_args<'s>(
        _: &dyn Args,
        _: &mut usize,
        _: usize,
        _: (),
        frame: &'s Frame<'s>,
        _: Option<&'s CallScope<'_>>,
    ) -> Result<WorldGuard<'s>, InteropError> {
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

    unsafe fn resolve(_: &Schema, _: &mut CallAccess) -> Result<(), InteropError> {
        Ok(())
    }

    unsafe fn from_args<'s>(
        _: &dyn Args,
        _: &mut usize,
        _: usize,
        _: (),
        frame: &'s Frame<'s>,
        _: Option<&'s CallScope<'_>>,
    ) -> Result<&'s Schema, InteropError> {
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
fn resource_id<T: Resource>(schema: &Schema) -> Result<ComponentId, InteropError> {
    let type_name = std::any::type_name::<T>();
    let type_index = schema
        .type_index_of(TypeId::of::<T>())
        .ok_or(InteropError::NoTypeTable(type_name))?;
    schema
        .type_table(type_index)
        .and_then(|table| table.component_id())
        .ok_or(ReferenceError::Unregistered(type_name).into())
}

impl<T: Resource> CallParam for Injected<R<'_, T>> {
    type Item<'s> = Injected<R<'s, T>>;
    type Resolved = ComponentId;

    unsafe fn resolve(
        schema: &Schema,
        access: &mut CallAccess,
    ) -> Result<ComponentId, InteropError> {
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
    ) -> Result<Injected<R<'s, T>>, InteropError> {
        // the id is the frame schema's only if the frame has one: the call checks it against the resolution
        frame.schema()?;
        let world = scope.ok_or(InteropError::NoWorld)?.world();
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

    unsafe fn resolve(
        schema: &Schema,
        access: &mut CallAccess,
    ) -> Result<ComponentId, InteropError> {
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
    ) -> Result<Injected<M<'s, T>>, InteropError> {
        // the id is the frame schema's only if the frame has one: the call checks it against the resolution
        frame.schema()?;
        let world = scope.ok_or(InteropError::NoWorld)?.world();
        // SAFETY: write access to the resource is claimed in the scope when the call starts, for 's
        let resource = unsafe { ReflectBase::Resource(component_id).ptr_mut(&world)? };
        // SAFETY: the resource of `component_id` is a `T`
        Ok(Injected(M(unsafe { resource.deref_mut::<T>() })))
    }

    fn script_type() -> Option<ScriptTypeDescriptor> {
        None
    }
}
