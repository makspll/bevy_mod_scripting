//! The call protocol: how scripts call Rust functions, with no value type in between.
//!
//! A language hands a call its arguments as [`Args`], borrowed views of its own values ([`Arg`]), and takes the result
//! through a [`Sink`] that writes straight into its own values. Typed Rust functions convert through [`FromArg`] and
//! [`IntoSink`]:
//!
//! ```text
//! lua: length({1, 2})  ->  Args [Arg::Table]  ->  fn length(v: Vec<f32>) -> f32  ->  sink.float(..)  ->  lua_pushnumber
//! ```
//!
//! Values kept past a call (stored callbacks, event payloads) are one more implementation of the protocol, in the
//! crates above this one.

pub mod access;
pub mod arg;
pub mod callable;
pub mod convert;
pub mod error;
pub mod function;
pub mod params;
pub mod reference;
pub mod registry;
pub mod repr;
pub mod schema_values;
pub mod script_type_descriptor;
pub mod sink;

pub use access::CallAccess;
pub use arg::{Arg, ArgFunction, ArgKind, ArgTable, ArgVisitor, Args, ReferenceArg, list_capacity};
pub use callable::{Callable, Frame};
pub use convert::{FromArg, IntoSink};
pub use error::{FunctionError, InteropError, LocationContext};
pub use function::IntoCallable;
pub use params::{CallParam, Injected, Rest, Union, UnionV};
pub use reference::{M, R, V};
pub use registry::{
    FunctionGroup, FunctionRegistry, FunctionScope, Functions, Receiver, RegisteredFunction,
    RegistryError,
};
pub use repr::{
    ReprRegistry, Reprs, ScriptRepr, ValueRepr, copied_value, with_reflect, with_reflect_mut,
};
pub use schema_values::{Bound, EnumVariantRef, call_bound};
pub use script_type_descriptor::{
    DataField, DataInfo, DataStructure, Param, ScriptTypeDescriptor, Signature,
};
pub use sink::{ListSink, MapSink, Sink, SinkFill};

#[doc(hidden)]
pub mod __private {
    pub use bevy_mod_scripting_schema::Schema;
}

#[cfg(test)]
mod test {
    use super::*;
    use bevy_mod_scripting_schema::{FunctionId, Member, MemberKey, Schema};
    use std::{
        any::TypeId,
        collections::{HashMap, HashSet, VecDeque},
        sync::Arc,
    };

    /// A value written into a sink, for assertions.
    #[derive(Debug, PartialEq)]
    enum Recorded {
        Unit,
        Bool(bool),
        Integer(i64),
        Float(f64),
        Str(String),
        List(Vec<Recorded>),
        Map(Vec<(Recorded, Recorded)>),
        Other,
    }

    impl Sink for Recorded {
        fn unit(&mut self) {
            *self = Recorded::Unit;
        }
        fn bool(&mut self, value: bool) {
            *self = Recorded::Bool(value);
        }
        fn integer(&mut self, value: i64) {
            *self = Recorded::Integer(value);
        }
        fn float(&mut self, value: f64) {
            *self = Recorded::Float(value);
        }
        fn str(&mut self, value: &str) {
            *self = Recorded::Str(value.to_owned());
        }
        fn reference(&mut self, _: bevy_mod_scripting_reference::ReflectReference) {
            *self = Recorded::Other;
        }
        fn type_index(&mut self, _: bevy_mod_scripting_schema::TypeIndex) {
            *self = Recorded::Other;
        }
        fn variant(&mut self, _: bevy_mod_scripting_schema::TypeIndex, _: u32) {
            *self = Recorded::Other;
        }
        fn function(&mut self, _: Arc<dyn Callable>) {
            *self = Recorded::Other;
        }
        fn list(
            &mut self,
            size_hint: usize,
            fill: &mut dyn FnMut(&mut dyn ListSink) -> Result<(), InteropError>,
        ) -> Result<(), InteropError> {
            let mut elements = Vec::with_capacity(size_hint);
            fill(&mut elements)?;
            *self = Recorded::List(elements);
            Ok(())
        }
        fn map(
            &mut self,
            size_hint: usize,
            fill: &mut dyn FnMut(&mut dyn MapSink) -> Result<(), InteropError>,
        ) -> Result<(), InteropError> {
            let mut entries = Vec::with_capacity(size_hint);
            fill(&mut entries)?;
            *self = Recorded::Map(entries);
            Ok(())
        }
    }

    impl ListSink for Vec<Recorded> {
        fn push(&mut self, element: &mut SinkFill<'_>) -> Result<(), InteropError> {
            let mut recorded = Recorded::Unit;
            element(&mut recorded)?;
            Vec::push(self, recorded);
            Ok(())
        }
    }

    impl MapSink for Vec<(Recorded, Recorded)> {
        fn insert(
            &mut self,
            key: &mut SinkFill<'_>,
            value: &mut SinkFill<'_>,
        ) -> Result<(), InteropError> {
            let (mut recorded_key, mut recorded_value) = (Recorded::Unit, Recorded::Unit);
            key(&mut recorded_key)?;
            value(&mut recorded_value)?;
            self.push((recorded_key, recorded_value));
            Ok(())
        }
    }

    /// A table argument: a sequence part and map entries.
    pub(crate) struct Table<'a> {
        pub(crate) sequence: &'a [Arg<'a>],
        pub(crate) entries: &'a [(Arg<'a>, Arg<'a>)],
    }

    impl ArgTable for Table<'_> {
        fn len(&self) -> usize {
            self.sequence.len()
        }
        fn with_index(
            &self,
            index: usize,
            visit: &mut ArgVisitor<'_>,
        ) -> Result<bool, InteropError> {
            self.sequence
                .get(index)
                .map(|arg| visit(*arg))
                .transpose()
                .map(|found| found.is_some())
        }
        fn with_key(&self, _: Arg<'_>, _: &mut ArgVisitor<'_>) -> Result<bool, InteropError> {
            Ok(false)
        }
        fn for_each(
            &self,
            visit: &mut dyn FnMut(Arg<'_>, Arg<'_>) -> Result<(), InteropError>,
        ) -> Result<(), InteropError> {
            self.entries
                .iter()
                .try_for_each(|(key, value)| visit(*key, *value))
        }
    }

    /// The one schema the functions here are resolved against.
    static SCHEMA: std::sync::LazyLock<Schema> = std::sync::LazyLock::new(Schema::default);

    fn call(function: &Arc<dyn Callable>, args: &[Arg<'_>]) -> Result<Recorded, InteropError> {
        let mut recorded = Recorded::Unit;
        function.resolve(&SCHEMA)?;
        function.call(&Frame::default(), &args, &mut recorded)?;
        Ok(recorded)
    }

    #[test]
    fn typed_functions_convert_through_the_protocol() {
        let add = (|a: i64, b: f32| a as f32 + b).into_callable();
        assert!(matches!(
            add.call(&Frame::default(), &&[][..], &mut Recorded::Unit),
            Err(InteropError::Unresolved)
        ));
        assert_eq!(
            call(&add, &[Arg::Integer(1), Arg::Float(0.5)]).unwrap(),
            Recorded::Float(1.5)
        );
        assert!(matches!(
            call(&add, &[Arg::Integer(1), Arg::Str("x")]),
            Err(InteropError::Argument { position: 1, .. })
        ));
        assert!(matches!(
            call(&add, &[Arg::Integer(1)]),
            Err(InteropError::ArgumentCount {
                expected: 2,
                received: 1
            })
        ));

        let non_max = (|a: nonmax::NonMaxU32| a).into_callable();
        assert_eq!(
            call(&non_max, &[Arg::Integer(3)]).unwrap(),
            Recorded::Integer(3)
        );
        for out_of_range in [-1, u32::MAX.into()] {
            assert!(call(&non_max, &[Arg::Integer(out_of_range)]).is_err());
        }

        let or_seven = (|a: Option<i64>| a.unwrap_or(7)).into_callable();
        assert_eq!(call(&or_seven, &[]).unwrap(), Recorded::Integer(7));

        // the rest of the arguments, and the frame
        let sum = (|base: f64, rest: Rest<f64>| base + rest.0.iter().sum::<f64>()).into_callable();
        let three = [Arg::Integer(1), Arg::Float(2.0), Arg::Integer(3)];
        assert_eq!(call(&sum, &three).unwrap(), Recorded::Float(6.0));
        assert_eq!(call(&sum, &three[..1]).unwrap(), Recorded::Float(1.0));
        assert!(matches!(
            call(&sum, &[Arg::Integer(1), Arg::Bool(true)]),
            Err(InteropError::Argument { position: 1, .. })
        ));
        let needs_world =
            (|_: bevy_mod_scripting_world::WorldGuard, _: Rest<i64>| ()).into_callable();
        assert!(matches!(
            call(&needs_world, &three),
            Err(InteropError::NoWorld)
        ));

        // tables in, lists and maps out, with non-string keys
        let doubled = (|values: Vec<f64>| {
            values
                .into_iter()
                .map(|value| value * 2.0)
                .collect::<Vec<_>>()
        })
        .into_callable();
        let sequence = Table {
            sequence: &[Arg::Integer(1), Arg::Float(2.5)],
            entries: &[],
        };
        assert_eq!(
            call(&doubled, &[Arg::Table(&sequence)]).unwrap(),
            Recorded::List(vec![Recorded::Float(2.0), Recorded::Float(5.0)])
        );
        // the other sequences, of the exact length for arrays
        let sequences = (|array: [f64; 2], deque: VecDeque<f64>, (a, b): (i64, f64)| {
            let set: HashSet<i64> = HashSet::from([a]);
            (array, deque, set, b)
        })
        .into_callable();
        let table = Arg::Table(&sequence);
        let floats = || Recorded::List(vec![Recorded::Float(1.0), Recorded::Float(2.5)]);
        assert_eq!(
            call(&sequences, &[table; 3]).unwrap(),
            Recorded::List(vec![
                floats(),
                floats(),
                Recorded::List(vec![Recorded::Integer(1)]),
                Recorded::Float(2.5)
            ])
        );
        let distinct = (|set: HashSet<i64>, _: [i64; 3]| set.len()).into_callable();
        assert!(matches!(
            call(&distinct, &[table; 2]),
            Err(InteropError::Argument { position: 1, .. })
        ));
        let inverted = (|map: HashMap<i64, String>| {
            map.into_iter()
                .map(|(key, value)| (value, key))
                .collect::<HashMap<_, _>>()
        })
        .into_callable();
        let entries = Table {
            sequence: &[],
            entries: &[(Arg::Integer(1), Arg::Str("a"))],
        };
        assert_eq!(
            call(&inverted, &[Arg::Table(&entries)]).unwrap(),
            Recorded::Map(vec![(Recorded::Str("a".to_owned()), Recorded::Integer(1))])
        );
    }

    #[test]
    fn registry_freezes_into_sorted_ids() {
        let mut registry = FunctionRegistry::default();
        let on_type = FunctionScope::OnType(TypeId::of::<f32>());
        let bms = FunctionScope::Namespace("bms".into());
        registry
            .insert(
                RegisteredFunction::new(on_type.clone(), "len", |values: Vec<f32>| values.len())
                    .with_docs("The number of values")
                    .with_arg_names(&["values"]),
            )
            .register(bms.clone(), "b", || 2i64)
            .register(bms.clone(), "a", || 3i64)
            .register(bms.clone(), "a", || 4i64);

        #[derive(bevy_reflect::Reflect)]
        struct Named {
            len: f32,
        }
        registry.register(FunctionScope::OnType(TypeId::of::<Named>()), "len", || 1i64);
        let mut type_registry = bevy_reflect::TypeRegistry::new();
        type_registry.register::<Named>();
        let mut schema = Schema::default();
        bevy_mod_scripting_schema::sources::reflection::insert_registered_types(
            &mut schema,
            &type_registry,
            &mut bevy_ecs::world::World::new(),
        );
        let (functions, errors) = registry.freeze(&mut schema, &type_registry);
        assert!(errors.is_empty());
        // methods are members of their type, over a field of the same name
        let len = MemberKey::Name(schema.symbols().symbol_of("len").unwrap());
        let len_in = |scope: &FunctionScope| {
            functions
                .in_scope(scope)
                .find(|(name, _)| *name == "len")
                .map(|(_, id)| id)
        };
        let member_of = |scope: &FunctionScope, type_id| {
            let type_index = schema.type_index_of(type_id).unwrap();
            let member = schema.type_table(type_index).unwrap().member(len).cloned();
            assert_eq!(member, len_in(scope).map(Member::Method));
        };
        member_of(&on_type, TypeId::of::<f32>());
        member_of(
            &FunctionScope::OnType(TypeId::of::<Named>()),
            TypeId::of::<Named>(),
        );
        let names: Vec<_> = functions
            .iter()
            .map(|(id, function)| (id.0, function.name.clone()))
            .collect();
        // `OnType` scopes first, in `TypeId` order
        assert_eq!(
            names,
            [
                (0, "len".into()),
                (1, "len".into()),
                (2, "a".into()),
                (3, "b".into())
            ]
        );
        let replaced = functions.get(FunctionId(2)).unwrap();
        let (mut recorded, no_args): (_, &[Arg<'_>]) = (Recorded::Unit, &[]);
        replaced
            .callable
            .call(&Frame::default(), &no_args, &mut recorded)
            .unwrap();
        assert_eq!(recorded, Recorded::Integer(4));

        // the signature comes from the conversions, docs and names from the registration
        let len = functions.get(len_in(&on_type).unwrap()).unwrap();
        assert!(matches!(
            &len.signature.params[..],
            [Param { script_type: ScriptTypeDescriptor::List(element), .. }] if matches!(element.as_ref(), ScriptTypeDescriptor::Primitive(info) if info.type_id() == TypeId::of::<f32>())
        ));
        assert!(matches!(
            len.signature.returns,
            ScriptTypeDescriptor::Primitive(info) if info.type_id() == TypeId::of::<usize>()
        ));
        assert_eq!(len.docs.as_deref(), Some("The number of values"));
        assert_eq!(len.signature.params[0].name.as_deref(), Some("values"));
    }
}
