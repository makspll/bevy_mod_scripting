//! The static reference to a type, as accessed through a type's global in scripts, i.e. `Vec3` in `Vec3.new{}`.

use std::any::TypeId;

use crate::CallError;
use bevy_mod_scripting_call::{Arg, Frame, FromArg, IntoSink, ScriptTypeDescriptor, Sink};
use bevy_mod_scripting_schema::Schema;
use bevy_mod_scripting_world::WorldGuard;
use bevy_reflect::{CreateTypeData, Reflect, TypeInfo};

/// A static reference to a type, what scripts see as the type's global.
///
/// Functions registered on this type are available on every type's static reference, i.e. `MyType.function(..)`.
/// When called this way, the first argument is the [`StaticTypeRef`] of the type, and is filled in automatically.
///
/// Functions registered on the type itself take priority over the ones registered here.
#[derive(Clone, Copy, Reflect, Debug, PartialEq)]
pub struct StaticTypeRef {
    /// The type this reference points to
    pub type_id: TypeId,
}

impl StaticTypeRef {
    /// Creates a static reference to the type with the given id
    pub fn new(type_id: TypeId) -> Self {
        Self { type_id }
    }

    /// The type information of the referenced type
    pub fn type_info(&self, world: &WorldGuard) -> Result<&'static TypeInfo, CallError> {
        registered_type_info(world, self.type_id)
    }
}

impl FromArg for StaticTypeRef {
    type Resolved = ();

    unsafe fn resolve(_: &Schema) -> Result<(), CallError> {
        Ok(())
    }

    unsafe fn from_arg(arg: Arg<'_>, _: (), frame: &Frame<'_>) -> Result<Self, CallError> {
        match arg {
            Arg::Type(type_index) => frame
                .schema()?
                .type_table(type_index)
                .and_then(|table| table.backing.type_id())
                .map(Self::new)
                .ok_or(CallError::message("the type is not a Rust type")),
            arg => Err(CallError::mismatch::<StaticTypeRef>(arg.kind())),
        }
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Primitive(<Self as bevy_reflect::Typed>::type_info())
    }
}

impl IntoSink for StaticTypeRef {
    type Resolved = ();

    unsafe fn resolve(_: &Schema) -> Result<(), CallError> {
        Ok(())
    }

    unsafe fn into_sink(
        self,
        _: (),
        sink: &mut dyn Sink,
        frame: &Frame<'_>,
    ) -> Result<(), CallError> {
        let type_index = frame
            .schema()?
            .type_index_of(self.type_id)
            .ok_or(CallError::NoTypeTable("a type passed to a script"))?;
        sink.type_index(type_index);
        Ok(())
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Primitive(<Self as bevy_reflect::Typed>::type_info())
    }
}

/// Type data hiding the functions registered on [`StaticTypeRef`] from a type, i.e. `MyType.new{}`, for types scripts
/// don't make or use that way, such as registrations. The type's own functions stay:
///
/// ```rust,ignore
/// #[derive(Reflect)]
/// #[reflect(NoTypeFunctions)]
/// struct Handle { .. }
/// ```
#[derive(Clone)]
pub struct ReflectNoTypeFunctions;

impl<T> CreateTypeData<T> for ReflectNoTypeFunctions {
    fn create_type_data(_: ()) -> Self {
        ReflectNoTypeFunctions
    }
}

/// Finds the type information of the registered type with the given id.
pub fn registered_type_info(
    world: &WorldGuard,
    type_id: TypeId,
) -> Result<&'static TypeInfo, CallError> {
    let registry = world.type_registry();
    let registry = registry.read();
    registry
        .get_type_info(type_id)
        .ok_or_else(|| CallError::message(format!("type with id {type_id:?} is not registered")))
}
