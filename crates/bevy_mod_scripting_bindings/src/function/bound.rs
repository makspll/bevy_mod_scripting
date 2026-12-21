//! Parameters and results of functions shared between many types, documented as the type they are bound to (see
//! [`ScriptTypeDescriptor::bind_self`]): `new` of the constructors group, seen as `Transform.new`, takes
//! [`SelfFields`] documented as `Transform.Fields`, and returns a [`SelfValue`] documented as a `Transform`.

use bevy_mod_scripting_call::ScriptTypeDescriptor;
use bevy_mod_scripting_reference::Reference;

use crate::{
    ScriptValue,
    function::documented::{DescribeArg, DescribeReturn, Documented},
};

/// The fields of the type (or variant) a shared function is bound to: a table, keyed by name, or for tuple-like types
/// by their index, or the fields in order. Read as the [`ScriptValue`] it is.
pub type SelfFields = Documented<ScriptValue, SelfFieldsDoc>;

/// Documents [`SelfFields`].
pub enum SelfFieldsDoc {}

impl DescribeArg for SelfFieldsDoc {
    fn script_type(_: ScriptTypeDescriptor) -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::SelfFields
    }
}

/// A value of the type a shared function is bound to, returned as the [`Reference`] it is.
pub type SelfValue = Documented<Reference, SelfValueDoc>;

/// Documents [`SelfValue`].
pub enum SelfValueDoc {}

impl DescribeReturn for SelfValueDoc {
    fn script_type(_: ScriptTypeDescriptor) -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::SelfValue
    }
}
