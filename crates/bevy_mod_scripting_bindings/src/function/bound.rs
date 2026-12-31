//! Parameters and results of functions shared between many types, documented as the type they are bound to (see
//! [`ScriptTypeDescriptor::bind_self`]): `new` of the constructors group, seen as `Transform.new`, takes
//! [`BoundFields`] documented as `Transform.Fields`, and returns a [`BoundValue`] documented as a `Transform`.

use bevy_mod_scripting_call::ScriptTypeDescriptor;
use bevy_mod_scripting_reference::ReflectReference;

use crate::{
    ScriptValue,
    function::documented::{DescribeArg, DescribeReturn, Documented},
};

/// The fields of the type (or variant) a shared function is bound to: a table, keyed by name, or for tuple-like types
/// by their index, or the fields in order. Read as the [`ScriptValue`] it is.
pub type BoundFields = Documented<ScriptValue, BoundFieldsDoc>;

/// Documents [`BoundFields`].
pub enum BoundFieldsDoc {}

impl DescribeArg for BoundFieldsDoc {
    fn script_type(_: ScriptTypeDescriptor) -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::BoundFields
    }
}

/// A value of the type a shared function is bound to, returned as the [`ReflectReference`] it is.
pub type BoundValue = Documented<ReflectReference, BoundValueDoc>;

/// Documents [`BoundValue`].
pub enum BoundValueDoc {}

impl DescribeReturn for BoundValueDoc {
    fn script_type(_: ScriptTypeDescriptor) -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::BoundValue
    }
}
