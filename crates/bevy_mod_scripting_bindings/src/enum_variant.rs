//! Variants of enums as scripts see them: an [`EnumVariantRef`], what `KeyCode.KeyA` is.

use crate::{
    EnumVariantRef, FunctionCallContext, InteropError,
    static_type::{rust_type_id, type_info_of},
};
use bevy_mod_scripting_schema::{Schema, TypeIndex};
use bevy_reflect::{PartialReflect, ReflectRef, TypeInfo, enums::VariantInfo};

/// What [`EnumVariantRef`]s are, read through reflection.
pub trait EnumVariantExt: Sized {
    /// The variant named `name`, if the type is an enum with such a variant.
    fn from_name(type_index: TypeIndex, type_info: &TypeInfo, name: &str) -> Option<Self>;

    /// The variant `value`, of the type `type_index`, is in, if the value is an enum.
    fn from_value(type_index: TypeIndex, value: &dyn PartialReflect) -> Option<Self>;

    /// The Rust type of the enum.
    fn type_id(&self, schema: &Schema) -> Result<std::any::TypeId, InteropError>;

    /// The type information of the enum.
    fn type_info(&self, ctxt: &FunctionCallContext) -> Result<&'static TypeInfo, InteropError>;

    /// Information about the variant.
    fn info(&self, ctxt: &FunctionCallContext) -> Result<&'static VariantInfo, InteropError>;

    /// The name of the variant.
    fn variant_name(&self, ctxt: &FunctionCallContext) -> Result<&'static str, InteropError> {
        self.info(ctxt).map(|info| info.name())
    }
}

impl EnumVariantExt for EnumVariantRef {
    fn from_name(type_index: TypeIndex, type_info: &TypeInfo, name: &str) -> Option<Self> {
        let TypeInfo::Enum(info) = type_info else {
            return None;
        };
        Some(Self {
            type_index,
            variant_index: info.index_of(name)? as u32,
        })
    }

    fn from_value(type_index: TypeIndex, value: &dyn PartialReflect) -> Option<Self> {
        match value.reflect_ref() {
            ReflectRef::Enum(value) => Some(Self {
                type_index,
                variant_index: value.variant_index() as u32,
            }),
            _ => None,
        }
    }

    fn type_id(&self, schema: &Schema) -> Result<std::any::TypeId, InteropError> {
        rust_type_id(schema, self.type_index)
    }

    fn type_info(&self, ctxt: &FunctionCallContext) -> Result<&'static TypeInfo, InteropError> {
        type_info_of(ctxt, self.type_index)
    }

    fn info(&self, ctxt: &FunctionCallContext) -> Result<&'static VariantInfo, InteropError> {
        match self.type_info(ctxt)? {
            TypeInfo::Enum(info) => info.variant_at(self.variant_index as usize),
            _ => None,
        }
        .ok_or_else(|| InteropError::invariant("a variant points to a missing variant"))
    }
}
