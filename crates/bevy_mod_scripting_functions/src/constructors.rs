//! The `new` constructors available on every type and enum variant, i.e. `MyType.new{...}` and `MyEnum.Variant:new{...}`.

use std::borrow::Cow;

use bevy_app::{App, Plugin};
use bevy_mod_scripting_bindings::{
    CallError, EnumVariantRef, FunctionCallContext, Reference, ScriptValue, StaticTypeRef, V,
    construct::construct_reference, function::namespace::NamespaceBuilder,
};

/// The type level constructor, registered once on [`StaticTypeRef`] and bound to the type
/// when accessed through a static type reference, i.e. `Type.new{...}`.
fn construct_type(
    ctxt: FunctionCallContext,
    type_ref: StaticTypeRef,
    // TODO: documented as the fields / a value of the bound type, once `BoundFields` / `BoundValue` are ported
    // payload: BoundFields,
    // ) -> Result<BoundValue, InteropError> {
    payload: ScriptValue,
) -> Result<Reference, CallError> {
    let world = ctxt.world()?;
    let type_info = type_ref.type_info(&world)?;
    // TODO: one-based indexes, once the call knows its language
    // construct_reference(&world, type_info, None, payload, ctxt.convert_to_0_indexed())
    //     .map(BoundValue)
    construct_reference(ctxt, type_info, None, payload, false)
}

/// The constructor of a variant, i.e. `MyEnum.Variant:new{...}`.
fn construct_variant(
    ctxt: FunctionCallContext,
    variant: V<EnumVariantRef>,
    // TODO: documented as the fields / a value of the variant, once `BoundFields` / `BoundValue` are ported
    // payload: BoundFields,
    // ) -> Result<BoundValue, InteropError> {
    payload: ScriptValue,
) -> Result<Reference, CallError> {
    let world = ctxt.world()?;
    construct_reference(
        ctxt,
        variant.type_info(&world)?,
        Some(variant.variant_name(&world)?),
        payload,
        // TODO: one-based indexes, once the call knows its language
        // ctxt.convert_to_0_indexed(),
        false,
    )
    // .map(BoundValue)
}

/// Adds a type level constructor to scripts, i.e. `MyType.new{ field = value }`, and to enum variants, i.e. `MyEnum.Variant:new{ field = value }`.
///
/// The constructor is a single function registered on [`StaticTypeRef`], and is made available on
/// every type's static reference. Functions registered on the type itself with the same name take priority.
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
        NamespaceBuilder::<EnumVariantRef>::new(app.world_mut()).register_documented(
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
        NamespaceBuilder::<StaticTypeRef>::new(app.world_mut()).register_documented(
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
            .unwrap()
            .read();
        for type_id in [
            TypeId::of::<StaticTypeRef>(),
            TypeId::of::<EnumVariantRef>(),
        ] {
            let scope = FunctionScope::OnType(type_id);
            assert!(registry.contains(&scope, "create"));
            assert!(!registry.contains(&scope, "new"));
        }
        let names = registry
            .iter()
            .find(|function| function.scope == FunctionScope::OnType(TypeId::of::<StaticTypeRef>()))
            .unwrap()
            .signature
            .params
            .iter()
            .map(|param| param.name.as_deref().unwrap_or_default().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(names, ["type", "payload"]);
    }
}
