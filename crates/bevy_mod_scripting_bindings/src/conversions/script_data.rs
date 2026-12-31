//! The conversions of `#[derive(ScriptData)]`: plain data, copied to and from scripts.
//!
//! A type is either reflected, which scripts hold references to, or plain data deriving `ScriptData`, never both:
//!
//! ```
//! # use bevy_mod_scripting_derive::ScriptData;
//! #[derive(ScriptData)]
//! #[script_data(bms_bindings_path = "bevy_mod_scripting_bindings")]
//! struct Options {
//!     name: String,
//! }
//! ```
//!
//! ```compile_fail,E0119
//! # use bevy_mod_scripting_derive::ScriptData;
//! #[derive(bevy_reflect::Reflect, ScriptData)]
//! #[script_data(bms_bindings_path = "bevy_mod_scripting_bindings")]
//! struct Options {
//!     name: String,
//! }
//! ```
//!
//! The parts of a data type resolve once, with the type: its [`FromArg::Resolved`] is the tuple of its parts'. A data
//! type can't hold itself, the tuple would hold itself too:
//!
//! ```compile_fail
//! # use bevy_mod_scripting_derive::ScriptData;
//! #[derive(ScriptData)]
//! #[script_data(bms_bindings_path = "bevy_mod_scripting_bindings")]
//! enum Tree {
//!     Leaf(f64),
//!     Branch(Vec<Tree>),
//! }
//! ```

use bevy_mod_scripting_call::{Arg, ArgTable, Frame, FromArg, InteropError, IntoSink, MapSink};

/// The table a data struct named `of` is read from.
pub fn data_table<'a>(of: &'static str, arg: Arg<'a>) -> Result<&'a dyn ArgTable, InteropError> {
    match arg {
        Arg::Table(table) => Ok(table),
        arg => Err(InteropError::message(format!(
            "`{of}` is passed as a table of its fields, got: {:?}",
            arg.kind()
        ))),
    }
}

/// Reads the field `name` of the struct `of` from `table` like an argument: a missing field is [`FromArg::missing`], so
/// `Option<T>` fields can be left out and others can't.
///
/// # Safety
/// As for [`FromArg::from_arg`]: `resolved` came from `T::resolve` against the frame's schema.
pub unsafe fn take_field<T: FromArg>(
    of: &'static str,
    table: &dyn ArgTable,
    name: &'static str,
    resolved: T::Resolved,
    frame: &Frame<'_>,
) -> Result<T, InteropError> {
    let in_field = |error: InteropError| error.with_context(format!("field `{name}` of `{of}`"));
    let mut value = None;
    table.with_key(Arg::Str(name), &mut |arg| {
        // SAFETY: the caller's guarantee
        value = Some(unsafe { T::from_arg(arg, resolved, frame) }.map_err(in_field)?);
        Ok(())
    })?;
    value
        .or_else(T::missing)
        .ok_or_else(|| InteropError::message(format!("missing field `{name}` of `{of}`")))
}

/// Fails if `table` holds keys other than `names`, the fields of the struct `of`, naming them.
pub fn check_fields(
    of: &'static str,
    table: &dyn ArgTable,
    names: &[&str],
) -> Result<(), InteropError> {
    table.for_each(&mut |key, _| match key {
        Arg::Str(key) if names.contains(&key) => Ok(()),
        Arg::Str(key) => Err(InteropError::message(format!(
            "unknown field `{key}` of `{of}`, the fields are: {}",
            names.join(", ")
        ))),
        key => Err(InteropError::message(format!(
            "`{of}` is a table of its fields by name, got a {:?} key",
            key.kind()
        ))),
    })
}

/// The error of a value of the enum `of` which none of its variants' types converts, with each variant's error.
pub fn no_variant(of: &'static str, errors: Vec<InteropError>) -> InteropError {
    let errors = errors
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ");
    InteropError::message(format!("`{of}` is none of its variants' types: {errors}"))
}

/// Writes the field `name` of a data struct into `map`. A `nil` value is no entry in Lua.
///
/// # Safety
/// As for [`IntoSink::into_sink`]: `resolved` came from `T::resolve` against the frame's schema.
pub unsafe fn write_field<T: IntoSink>(
    map: &mut dyn MapSink,
    name: &'static str,
    value: T,
    resolved: T::Resolved,
    frame: &Frame<'_>,
) -> Result<(), InteropError> {
    let mut value = Some(value);
    map.insert(
        &mut |sink| {
            sink.str(name);
            Ok(())
        },
        &mut |sink| match value.take() {
            // SAFETY: the caller's guarantee
            Some(value) => unsafe { value.into_sink(resolved, sink, frame) },
            None => Ok(()),
        },
    )
}

#[cfg(test)]
mod test {
    use crate::{ByName, FunctionOf, ScriptValue};
    use bevy_ecs::{reflect::AppTypeRegistry, world::World};
    use bevy_mod_scripting_call::{
        Arg, DataInfo, DataStructure, Frame, FromArg, IntoSink, ScriptTypeDescriptor,
    };
    use bevy_mod_scripting_derive::ScriptData;
    use bevy_mod_scripting_schema::Schema;
    use bevy_reflect::Reflect;

    #[derive(Reflect, Debug, PartialEq)]
    enum Direction {
        Row,
        ColumnReverse,
        Custom(f32),
    }

    /// A size
    #[derive(ScriptData)]
    #[script_data(bms_bindings_path = "crate", namespace = "test")]
    enum Size {
        Named(ByName<Direction>),
        Pixels(f64),
        Text(String),
    }

    /// The options of a test
    #[derive(ScriptData)]
    #[script_data(bms_bindings_path = "crate", namespace = "test")]
    struct Options {
        name: String,
        size: Option<Size>,
        on_done: Option<FunctionOf<(f64,), bool>>,
    }

    fn table(entries: &[(&str, ScriptValue)]) -> ScriptValue {
        ScriptValue::Map(entries.iter().map(|(k, v)| (text(k), v.clone())).collect())
    }

    fn text(s: &str) -> ScriptValue {
        ScriptValue::String(s.to_owned().into())
    }

    /// Reads `value` as `T` with a frame carrying `schema`.
    fn read<T: FromArg>(schema: &Schema, value: &ScriptValue) -> Result<T, crate::InteropError> {
        // SAFETY: no world, whose component ids could mismatch
        let frame = unsafe { Frame::new(None, Some(schema)) };
        let mut result = None;
        value.with_arg(&mut |arg: Arg<'_>| {
            result = Some(T::read(arg, &frame));
            Ok(())
        })?;
        result.unwrap_or_else(|| Err(crate::InteropError::message("not visited")))
    }

    #[test]
    fn structs_unions_and_names_convert_and_describe_themselves() {
        let mut world = World::default();
        world
            .get_resource_or_init::<AppTypeRegistry>()
            .write()
            .register::<Direction>();
        crate::ScriptSchema::freeze(&mut world);
        let schema = world.resource::<crate::ScriptSchema>().schema.clone();
        let options = |entries: &[(&str, ScriptValue)]| read::<Options>(&schema, &table(entries));
        let size = |value| match options(&[("name", text("a")), ("size", value)]) {
            Ok(Options {
                size: Some(size), ..
            }) => size,
            _ => panic!("no size"),
        };

        let converted = options(&[("name", text("a"))]).expect("converts");
        assert_eq!(converted.name, "a");
        assert!(converted.size.is_none() && converted.on_done.is_none());
        // the first type which converts it, names before text
        assert!(matches!(size(ScriptValue::Integer(5)), Size::Pixels(5.0)));
        assert!(matches!(
            size(text("Row")),
            Size::Named(ByName(Direction::Row))
        ));
        assert!(matches!(
            size(text("ColumnReverse")),
            Size::Named(ByName(Direction::ColumnReverse))
        ));
        // names are exact, anything else is text
        assert!(matches!(size(text("row")), Size::Text(t) if t == "row"));
        // variants with fields can't be named, the name is text then
        assert!(matches!(size(text("Custom")), Size::Text(t) if t == "Custom"));
        // none converts: every variant's error
        let none = read::<Size>(&schema, &ScriptValue::Unit)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(none.contains("is none of its variants' types"), "{none}");

        let error = |entries: &[(&str, ScriptValue)]| {
            options(entries)
                .err()
                .map(|e| e.to_string())
                .unwrap_or_default()
        };
        assert!(error(&[("size", ScriptValue::Integer(1))]).contains("missing field `name`"));
        let unknown = error(&[("name", text("a")), ("nmae", text("b"))]);
        assert!(
            unknown.contains("unknown field `nmae`") && unknown.contains("name, size, on_done"),
            "{unknown}"
        );
        assert!(error(&[("name", ScriptValue::Integer(1))]).contains("field `name` of `Options`"));
        assert!(
            read::<ByName<Direction>>(&schema, &text("rows"))
                .err()
                .is_some_and(|e| e.to_string().contains("\"Row\", \"ColumnReverse\""))
        );

        // back to a table
        let converted =
            options(&[("name", text("a")), ("size", text("ColumnReverse"))]).expect("converts");
        let mut back = ScriptValue::Unit;
        // SAFETY: no world
        let frame = unsafe { Frame::new(None, Some(&schema)) };
        converted.write(&mut back, &frame).expect("writes");
        let ScriptValue::Map(map) = back else {
            panic!("not a table")
        };
        let field = |name: &str| {
            map.iter()
                .find(|(key, _)| matches!(key, ScriptValue::String(key) if key == name))
                .map(|(_, value)| value)
        };
        assert!(matches!(field("size"), Some(ScriptValue::String(s)) if s == "ColumnReverse"));
        assert!(field("name").is_some());

        // a callback field holds the function it was passed
        let is_big = crate::IntoCallable::into_callable(|size: f64| size > 1.0);
        let Ok(Options {
            on_done: Some(on_done),
            ..
        }) = options(&[
            ("name", text("a")),
            ("on_done", ScriptValue::Function(is_big.clone())),
        ])
        else {
            panic!("no callback")
        };
        assert!(std::sync::Arc::ptr_eq(&on_done.0, &is_big));

        let ScriptTypeDescriptor::Data(DataInfo {
            identifier,
            namespace,
            docs,
            structure: DataStructure::Fields(fields),
            ..
        }) = <Options as IntoSink>::script_type()
        else {
            panic!("not a struct")
        };
        assert_eq!(
            (*identifier, *namespace, *docs),
            ("Options", Some("test"), Some("The options of a test"))
        );
        // optional by their type: `Option<T>` defaults to `nil`
        assert_eq!(
            fields
                .iter()
                .map(|f| (f.name, (f.has_default)()))
                .collect::<Vec<_>>(),
            [("name", false), ("size", true), ("on_done", true)]
        );
        // an enum is a named data type, a union of its variants' types
        let ScriptTypeDescriptor::Option(size) = (fields[1].script_type)() else {
            panic!()
        };
        let ScriptTypeDescriptor::Data(DataInfo {
            identifier: "Size",
            namespace: Some("test"),
            docs: Some("A size"),
            structure: DataStructure::Union(variants),
            ..
        }) = *size
        else {
            panic!("not a named union: {size:?}")
        };
        let variants = variants.iter().map(|variant| variant()).collect::<Vec<_>>();
        assert!(matches!(&variants[..], [
            ScriptTypeDescriptor::Union(names),
            ScriptTypeDescriptor::Primitive(_),
            ScriptTypeDescriptor::Primitive(_),
        ] if matches!(&names[..], [ScriptTypeDescriptor::Literal(a), ScriptTypeDescriptor::Literal(b)] if a == "Row" && b == "ColumnReverse")));
        let ScriptTypeDescriptor::Option(on_done) = (fields[2].script_type)() else {
            panic!()
        };
        assert!(matches!(
            *on_done,
            ScriptTypeDescriptor::FunctionOf { ref params, .. } if params.len() == 1
        ));
    }
}
