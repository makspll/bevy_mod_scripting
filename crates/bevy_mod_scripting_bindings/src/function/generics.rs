//! Generic parameters, which reflection can only see through the types they are instantiated with.

use std::{any::TypeId, marker::PhantomData, ops::Deref};

use bevy_app::App;
use bevy_asset::Asset;
use bevy_ecs::resource::Resource;
use bevy_mod_scripting_call::{
    Arg, CallError, Frame, FromArg, IntoSink, ScriptTypeDescriptor, Sink,
};
use bevy_mod_scripting_reference::Reference;
use bevy_mod_scripting_schema::Schema;
use bevy_reflect::{CreateTypeData, Reflect, TypeInfo, TypeRegistry, Typed};

/// Stands in for the generic parameter of a generic type, so the type's definition can be reflected.
///
/// Reflecting `Time<A>` gives `context: A` wherever the definition says `context: T`, which instantiations
/// like `Time<Virtual>` can't tell apart from a field that happens to be of the argument's type.
/// It implements the traits generic parameters are commonly bounded by, so it can instantiate most generic types,
/// types with more parameters use [`B`] and [`C`] too, and types with other bounds a [`generic_marker`](crate::generic_marker) of their own.
///
/// In the signature of a script function, it is a parameter of the function, see [`TypeOf`] and [`ValueOf`].
#[derive(Reflect, Asset, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
#[reflect(GenericMarker)]
pub struct A;

/// Type data marking a type as a generic marker, see [`generic_marker`](crate::generic_marker).
#[derive(Clone)]
pub struct ReflectGenericMarker;

impl<T> CreateTypeData<T> for ReflectGenericMarker {
    fn create_type_data(_: ()) -> Self {
        ReflectGenericMarker
    }
}

/// Whether the type is a generic marker: [`A`], [`B`], [`C`], or one declared with [`generic_marker`](crate::generic_marker) and registered.
pub fn is_generic_marker(type_registry: &TypeRegistry, type_id: TypeId) -> bool {
    [TypeId::of::<A>(), TypeId::of::<B>(), TypeId::of::<C>()].contains(&type_id)
        || type_registry
            .get_type_data::<ReflectGenericMarker>(type_id)
            .is_some()
}

/// Declares a marker standing for a generic parameter like [`A`], for generic types with more parameters or with
/// bounds [`A`] doesn't satisfy, which the declaring crate implements on the marker:
/// ```rust,ignore
/// generic_marker! {
///     /// Stands for the material of `MeshMaterial2d<M>`
///     pub struct M2d;
/// }
/// impl Material2d for M2d {}
/// app.register_type::<M2d>()
///     .register_generic_type::<MeshMaterial2d<M2d>>("sprite", &["M"], "...");
/// ```
/// The declaring crate needs `bevy_reflect`, and must register the marker, so it's not documented as a type of its own.
#[macro_export]
macro_rules! generic_marker {
    ($(#[$meta:meta])* $vis:vis struct $name:ident;) => {
        $(#[$meta])*
        #[derive(
            ::bevy_reflect::Reflect, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug,
        )]
        #[reflect($crate::function::generics::GenericMarker)]
        $vis struct $name;
    };
}

generic_marker! {
    /// Stands for the second parameter of a generic type, see [`A`].
    pub struct B;
}

generic_marker! {
    /// Stands for the third parameter of a generic type, see [`A`].
    pub struct C;
}

/// A type passed to a generic script function, converted as `R`, i.e. the component type `get_component` takes:
///
/// ```rust,ignore
/// fn get_component(entity: V<Entity>, registration: TypeOf<V<ScriptComponentRegistration>, A>)
///     -> Result<Option<ValueOf<A>>, CallError>
/// ```
///
/// `M` is the marker standing for the function's parameter ([`A`]), [`ValueOf`] values of the same marker are of that type.
/// It only changes how the function is documented.
///
/// A type passed as a `String` is named by its path, i.e. `get_type_by_name("bevy_transform::components::transform::Transform")`.
pub struct TypeOf<R, M>(pub R, PhantomData<fn() -> M>);

impl<R, M> TypeOf<R, M> {
    /// Wrap the value the type is passed as.
    pub fn new(inner: R) -> Self {
        TypeOf(inner, PhantomData)
    }

    /// Unwrap the value the type is passed as.
    pub fn into_inner(self) -> R {
        self.0
    }
}

impl<R, M> Deref for TypeOf<R, M> {
    type Target = R;

    fn deref(&self) -> &R {
        &self.0
    }
}

impl<R: FromArg, M: Typed> FromArg for TypeOf<R, M> {
    type Resolved = R::Resolved;

    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, CallError> {
        // SAFETY: the caller's guarantee
        unsafe { R::resolve(schema) }
    }

    unsafe fn from_arg(
        arg: Arg<'_>,
        resolved: Self::Resolved,
        frame: &Frame<'_>,
    ) -> Result<Self, CallError> {
        // SAFETY: the caller's guarantee
        unsafe { R::from_arg(arg, resolved, frame) }.map(TypeOf::new)
    }

    fn missing() -> Option<Self> {
        R::missing().map(TypeOf::new)
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::TypeOf(M::type_info(), Box::new(R::script_type()))
    }
}

impl<R: IntoSink, M: Typed> IntoSink for TypeOf<R, M> {
    type Resolved = R::Resolved;

    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, CallError> {
        // SAFETY: the caller's guarantee
        unsafe { R::resolve(schema) }
    }

    unsafe fn into_sink(
        self,
        resolved: Self::Resolved,
        sink: &mut dyn Sink,
        frame: &Frame<'_>,
    ) -> Result<(), CallError> {
        // SAFETY: the caller's guarantee
        unsafe { self.0.into_sink(resolved, sink, frame) }
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::TypeOf(M::type_info(), Box::new(R::script_type()))
    }
}

/// A value of the type a [`TypeOf`] with the same marker was given, i.e. the component `get_component` returns,
/// or of a parameter of the function, i.e. `fn signal(initial: ValueOf<A, ScriptValue>) -> V<Signal<A>>`.
///
/// It converts as `R`, a reference unless given, and only changes how the function is documented.
pub struct ValueOf<M, R = Reference>(pub R, PhantomData<fn() -> M>);

impl<M, R> ValueOf<M, R> {
    /// Wrap the value.
    pub fn new(inner: R) -> Self {
        ValueOf(inner, PhantomData)
    }

    /// Unwrap the value.
    pub fn into_inner(self) -> R {
        self.0
    }
}

impl<M, R> Deref for ValueOf<M, R> {
    type Target = R;

    fn deref(&self) -> &R {
        &self.0
    }
}

impl<M: Typed, R: FromArg> FromArg for ValueOf<M, R> {
    type Resolved = R::Resolved;

    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, CallError> {
        // SAFETY: the caller's guarantee
        unsafe { R::resolve(schema) }
    }

    unsafe fn from_arg(
        arg: Arg<'_>,
        resolved: Self::Resolved,
        frame: &Frame<'_>,
    ) -> Result<Self, CallError> {
        // SAFETY: the caller's guarantee
        unsafe { R::from_arg(arg, resolved, frame) }.map(ValueOf::new)
    }

    fn missing() -> Option<Self> {
        R::missing().map(ValueOf::new)
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Val(M::type_info())
    }
}

impl<M: Typed, R: IntoSink> IntoSink for ValueOf<M, R> {
    type Resolved = R::Resolved;

    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, CallError> {
        // SAFETY: the caller's guarantee
        unsafe { R::resolve(schema) }
    }

    unsafe fn into_sink(
        self,
        resolved: Self::Resolved,
        sink: &mut dyn Sink,
        frame: &Frame<'_>,
    ) -> Result<(), CallError> {
        // SAFETY: the caller's guarantee
        unsafe { self.0.into_sink(resolved, sink, frame) }
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Val(M::type_info())
    }
}

/// A generic type declared for documentation, see [`GenericTypesAppExt::register_generic_type`].
#[derive(Clone, Debug)]
pub struct GenericTypeDeclaration {
    /// The generic type instantiated with markers in place of its parameters, i.e. `Handle<A>`
    pub type_info: &'static TypeInfo,
    /// The namespace of the generic type, i.e. `asset` for `Handle`
    pub namespace: &'static str,
    /// The names of the parameters, in order
    pub params: Vec<&'static str>,
    /// The documentation of the generic type
    pub documentation: &'static str,
}

/// The generic types declared for documentation, which documentation generators describe in terms of their parameters.
#[derive(Resource, Default, Clone, Debug)]
pub struct AppGenericTypes(pub Vec<GenericTypeDeclaration>);

/// Declares generic types for documentation, see [`AppGenericTypes`].
pub trait GenericTypesAppExt {
    /// Declares a generic type, so its instantiations are documented as such instead of as unrelated types.
    ///
    /// `G` is the generic type instantiated with [`A`] in place of its parameter, i.e. `Time<A>`, `namespace` is the one
    /// of its instantiations, i.e. `time`, and `params` names the parameters in order, i.e. `["T"]`.
    /// Also registers [`A`], so reflection can describe the uses of the parameter which only expose type ids, i.e. `HashSet<A>`.
    fn register_generic_type<G: Typed>(
        &mut self,
        namespace: &'static str,
        params: &[&'static str],
        documentation: &'static str,
    ) -> &mut Self;
}

impl GenericTypesAppExt for App {
    fn register_generic_type<G: Typed>(
        &mut self,
        namespace: &'static str,
        params: &[&'static str],
        documentation: &'static str,
    ) -> &mut Self {
        self.register_type::<A>()
            .register_type::<B>()
            .register_type::<C>();
        self.world_mut()
            .get_resource_or_init::<AppGenericTypes>()
            .0
            .push(GenericTypeDeclaration {
                type_info: G::type_info(),
                namespace,
                params: params.to_vec(),
                documentation,
            });
        self
    }
}
