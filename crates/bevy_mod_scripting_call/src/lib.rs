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

pub mod arg;
pub mod callable;
pub mod convert;
pub mod error;
pub mod registry;
pub mod sink;
pub mod typed;

pub use arg::{Arg, ArgFunction, ArgKind, ArgTable, ArgVisitor, Args, RootRef};
pub use callable::{Callable, Frame};
pub use convert::{FromArg, IntoSink};
pub use error::CallError;
pub use registry::{FunctionRegistry, Functions, Namespace, RegisteredFunction, RegistryError};
pub use sink::{ListSink, MapSink, Sink, SinkFill};
pub use typed::IntoCallable;

#[cfg(test)]
mod test {
    use super::*;
    use std::{any::TypeId, collections::HashMap, sync::Arc};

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
        fn reference(&mut self, _: &dyn RootRef, _: bevy_mod_scripting_schema::Place) {
            *self = Recorded::Other;
        }
        fn type_index(&mut self, _: bevy_mod_scripting_schema::TypeIndex) {
            *self = Recorded::Other;
        }
        fn function(&mut self, _: Arc<dyn Callable>) {
            *self = Recorded::Other;
        }
        fn list(
            &mut self,
            size_hint: usize,
            fill: &mut dyn FnMut(&mut dyn ListSink) -> Result<(), CallError>,
        ) -> Result<(), CallError> {
            let mut elements = Vec::with_capacity(size_hint);
            fill(&mut elements)?;
            *self = Recorded::List(elements);
            Ok(())
        }
        fn map(
            &mut self,
            size_hint: usize,
            fill: &mut dyn FnMut(&mut dyn MapSink) -> Result<(), CallError>,
        ) -> Result<(), CallError> {
            let mut entries = Vec::with_capacity(size_hint);
            fill(&mut entries)?;
            *self = Recorded::Map(entries);
            Ok(())
        }
    }

    impl ListSink for Vec<Recorded> {
        fn push(&mut self, element: &mut SinkFill<'_>) -> Result<(), CallError> {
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
        ) -> Result<(), CallError> {
            let (mut recorded_key, mut recorded_value) = (Recorded::Unit, Recorded::Unit);
            key(&mut recorded_key)?;
            value(&mut recorded_value)?;
            self.push((recorded_key, recorded_value));
            Ok(())
        }
    }

    /// A table argument: a sequence part and map entries.
    struct Table<'a> {
        sequence: &'a [Arg<'a>],
        entries: &'a [(Arg<'a>, Arg<'a>)],
    }

    impl ArgTable for Table<'_> {
        fn len(&self) -> usize {
            self.sequence.len()
        }
        fn with_index(&self, index: usize, visit: &mut ArgVisitor<'_>) -> Result<bool, CallError> {
            self.sequence
                .get(index)
                .map(|arg| visit(*arg))
                .transpose()
                .map(|found| found.is_some())
        }
        fn with_key(&self, _: Arg<'_>, _: &mut ArgVisitor<'_>) -> Result<bool, CallError> {
            Ok(false)
        }
        fn for_each(
            &self,
            visit: &mut dyn FnMut(Arg<'_>, Arg<'_>) -> Result<(), CallError>,
        ) -> Result<(), CallError> {
            self.entries
                .iter()
                .try_for_each(|(key, value)| visit(*key, *value))
        }
    }

    fn call(function: &Arc<dyn Callable>, args: &[Arg<'_>]) -> Result<Recorded, CallError> {
        let mut recorded = Recorded::Unit;
        function.call(&Frame::default(), &args, &mut recorded)?;
        Ok(recorded)
    }

    #[test]
    fn typed_functions_convert_through_the_protocol() {
        let add = (|a: i64, b: f32| a as f32 + b).into_callable();
        assert_eq!(
            call(&add, &[Arg::Integer(1), Arg::Float(0.5)]).unwrap(),
            Recorded::Float(1.5)
        );
        assert!(matches!(
            call(&add, &[Arg::Integer(1), Arg::Str("x")]),
            Err(CallError::Argument { position: 1, .. })
        ));
        assert!(matches!(
            call(&add, &[Arg::Integer(1)]),
            Err(CallError::ArgumentCount {
                expected: 2,
                received: 1
            })
        ));

        let or_seven = (|a: Option<i64>| a.unwrap_or(7)).into_callable();
        assert_eq!(call(&or_seven, &[]).unwrap(), Recorded::Integer(7));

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
        let on_type = Namespace::OnType(TypeId::of::<f32>());
        registry
            .register(on_type, "len", || 1i64)
            .register(Namespace::Global, "b", || 2i64)
            .register(Namespace::Global, "a", || 3i64)
            .register(Namespace::Global, "a", || 4i64)
            .register(Namespace::Global, "removed", || ());
        assert!(registry.remove(Namespace::Global, "removed").is_some());
        assert!(!registry.contains(Namespace::Global, "removed"));

        let mut functions = registry.freeze().unwrap();
        let names: Vec<_> = functions
            .iter()
            .map(|(id, function)| (id.0, function.name.clone()))
            .collect();
        assert_eq!(names, [(0, "a".into()), (1, "b".into()), (2, "len".into())]);
        let replaced = functions
            .get(bevy_mod_scripting_schema::FunctionId(0))
            .unwrap();
        assert_eq!(call(&replaced.callable, &[]).unwrap(), Recorded::Integer(4));

        assert_eq!(
            functions.append(Namespace::Global, "a", || ()),
            Err(RegistryError::AlreadyRegistered(
                bevy_mod_scripting_schema::FunctionId(0)
            ))
        );
        assert_eq!(
            functions.append(on_type, "a", || ()),
            Ok(bevy_mod_scripting_schema::FunctionId(3))
        );
        assert_eq!(
            functions.id_of(on_type, "a"),
            Some(bevy_mod_scripting_schema::FunctionId(3))
        );
    }
}
