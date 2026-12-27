//! The `new` constructors available on every type and enum variant, i.e. `MyType.new{...}` and `MyEnum.Variant.new{...}`.

use std::borrow::Cow;

use bevy_app::{App, Plugin};
use bevy_mod_scripting_bindings::{
    BoundFields, BoundValue, EnumVariantExt, EnumVariantRef, FunctionCallContext, FunctionGroup,
    InteropError, Receiver, ReflectNoConstructor, TypeIndex, construct::construct_reference,
    function::namespace::NamespaceBuilder, type_info_of,
};
use bevy_reflect::TypeRegistration;

/// The constructor of every type, i.e. `MyType.new{...}`, see [`ConstructorsPlugin`].
pub enum Constructors {}

/// The constructor of every enum variant, i.e. `MyEnum.Variant.new{...}`, see [`ConstructorsPlugin`].
pub enum VariantConstructors {}

/// Whether scripts construct values of the type: unless it opts out with [`ReflectNoConstructor`].
fn constructible(registration: &TypeRegistration) -> bool {
    !registration.contains::<ReflectNoConstructor>()
}

/// The type level constructor, bound to the type it's reached on, i.e. `Type.new{...}`.
fn construct_type(
    ctxt: FunctionCallContext,
    type_index: TypeIndex,
    payload: BoundFields,
) -> Result<BoundValue, InteropError> {
    construct_reference(
        ctxt,
        type_info_of(&ctxt, type_index)?,
        None,
        payload.0,
        ctxt.convert_to_0_indexed(),
    )
    .map(BoundValue::new)
}

/// The constructor of a variant, bound to the variant it's reached on, i.e. `MyEnum.Variant.new{...}`.
fn construct_variant(
    ctxt: FunctionCallContext,
    variant: EnumVariantRef,
    payload: BoundFields,
) -> Result<BoundValue, InteropError> {
    construct_reference(
        ctxt,
        variant.type_info(&ctxt)?,
        Some(variant.variant_name(&ctxt)?),
        payload.0,
        ctxt.convert_to_0_indexed(),
    )
    .map(BoundValue::new)
}

/// Adds a type level constructor to scripts, i.e. `MyType.new{ field = value }`, and to enum variants, i.e. `MyEnum.Variant.new{ field = value }`.
///
/// The constructors are groups ([`Constructors`], [`VariantConstructors`]) on every type not opting out with
/// [`ReflectNoConstructor`]. Functions registered on the type itself with the same name take priority.
/// The global `construct` function is always available for types whose own functions shadow the constructor.
///
/// The constructor takes a table of fields, keyed by name or index, or a list of the fields in order.
/// Missing fields are filled in from the type's `Default` (for enums, only if it is the variant being constructed),
/// then from the `Default` of the field's type.
pub struct ConstructorsPlugin {
    /// The name the constructor is available under in scripts.
    pub constructor_name: Cow<'static, str>,
}

impl Default for ConstructorsPlugin {
    fn default() -> Self {
        Self {
            constructor_name: Cow::Borrowed("new"),
        }
    }
}

impl Plugin for ConstructorsPlugin {
    fn build(&self, app: &mut App) {
        NamespaceBuilder::<VariantConstructors>::group(
            app.world_mut(),
            FunctionGroup {
                name: Cow::Borrowed("VariantConstructors"),
                receiver: Receiver::Variant,
                applies_to: Some(constructible),
                docs: Some(Cow::Borrowed("The constructor of every enum variant.")),
            },
        )
        .register_documented(
            self.constructor_name.clone(),
            construct_variant,
            "Constructs a value of this enum variant from a table of its fields.\n\
             Missing fields are filled in from the enum's default if it is this variant, then from the defaults of the fields' types.\n\n\
             Arguments:\n\
             * `variant`: The variant to construct.\n\
             * `payload`: The fields of the variant, keyed by name or index, or a list of the fields in order.\n\
             Returns:\n\
             * `reference`: The constructed value.",
            &["ctxt", "variant", "payload"],
        );
        NamespaceBuilder::<Constructors>::group(
            app.world_mut(),
            FunctionGroup {
                name: Cow::Borrowed("Constructors"),
                receiver: Receiver::Type,
                applies_to: Some(constructible),
                docs: Some(Cow::Borrowed("The constructor of every type.")),
            },
        )
        .register_documented(
            self.constructor_name.clone(),
            construct_type,
            "Constructs a new instance of the type from a table of its fields.\n\
             Missing fields are filled in from the type's default, then from the defaults of the fields' types.\n\
             For enums use the `variant` key, or construct from a variant directly.\n\n\
             Arguments:\n\
             * `type`: The type to construct.\n\
             * `payload`: The fields of the type, keyed by name or index, or a list of the fields in order.\n\
             Returns:\n\
             * `reference`: The constructed value.",
            &["ctxt", "type", "payload"],
        );
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use bevy_mod_scripting_bindings::{AppScriptFunctionRegistry, FunctionScope};
    use std::any::TypeId;

    #[test]
    fn constructor_name_is_configurable_and_arguments_skip_the_context() {
        let mut app = App::new();
        app.add_plugins(ConstructorsPlugin {
            constructor_name: "create".into(),
        });
        let registry = app
            .world()
            .get_resource::<AppScriptFunctionRegistry>()
            .unwrap();
        let registry = &registry.0;
        for (marker, receiver) in [
            (TypeId::of::<Constructors>(), Receiver::Type),
            (TypeId::of::<VariantConstructors>(), Receiver::Variant),
        ] {
            let names: Vec<_> = registry
                .iter()
                .filter(|function| function.scope == FunctionScope::Group(marker))
                .map(|function| function.name.as_ref())
                .collect();
            assert_eq!(names, ["create"]);
            assert_eq!(registry.group(marker).unwrap().receiver, receiver);
        }
        let names = registry
            .iter()
            .find(|function| function.scope == FunctionScope::Group(TypeId::of::<Constructors>()))
            .unwrap()
            .signature
            .params
            .iter()
            .map(|param| param.name.as_deref().unwrap_or_default().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(names, ["type", "payload"]);
    }
}
