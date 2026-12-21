//! Registering the functions scripts call

pub mod bound;
pub mod context;
pub mod documented;
pub mod function_of;
pub mod generics;
pub mod lookup;
pub mod namespace;
pub mod registry;

pub use bound::*;
pub use context::*;
pub use documented::*;
pub use function_of::*;
pub use generics::*;
pub use lookup::*;
pub use namespace::*;
pub use registry::*;

#[cfg(test)]
#[allow(dead_code)]
mod test {
    use bevy_ecs::{reflect::AppTypeRegistry, world::World};
    use bevy_mod_scripting_call::{FunctionScope, ScriptTypeDescriptor};
    use bevy_mod_scripting_derive::script_bindings;
    use bevy_reflect::Reflect;

    use crate::{R, ScriptSchema};

    #[test]
    fn test_macro_generates_correct_registrator_function() {
        #[derive(Reflect)]
        struct TestStruct;

        #[script_bindings(bms_bindings_path = "crate", name = "test_fn")]
        impl TestStruct {
            /// My docs !!
            fn test_fn(_self: R<TestStruct>, mut _arg1: usize) {}
        }

        let mut test_world = World::default();
        test_world
            .get_resource_or_init::<AppTypeRegistry>()
            .write()
            .register::<TestStruct>();
        register_test_fn(&mut test_world);
        ScriptSchema::freeze(&mut test_world);
        let functions = &test_world.resource::<ScriptSchema>().functions;
        let scope = FunctionScope::OnType(std::any::TypeId::of::<TestStruct>());
        let test_fn = functions
            .in_scope(&scope)
            .find(|(name, _)| *name == "test_fn")
            .and_then(|(_, id)| functions.get(id))
            .expect("registered");

        assert_eq!(test_fn.docs.as_deref(), Some("My docs !!"));
        let params = &test_fn.signature.params;
        assert_eq!(params.len(), 2);
        assert_eq!(params[0].name.as_deref(), Some("_self"));
        assert!(matches!(
            params[0].script_type,
            ScriptTypeDescriptor::Ref(_)
        ));
        assert_eq!(params[1].name.as_deref(), Some("_arg1"));
        assert!(matches!(
            params[1].script_type,
            ScriptTypeDescriptor::Primitive(_)
        ));
        assert!(matches!(
            test_fn.signature.returns,
            ScriptTypeDescriptor::Unit
        ));
    }
}
