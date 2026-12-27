//! Derive macros for BMS

mod derive;

#[proc_macro_derive(ScriptType, attributes(script_type))]
/// A reflected type taken and returned **by value** without the `V<T>` wrapper: `FromArg` and `IntoSink` forward to
/// `V<Self>`, so it converts, and is documented, exactly like one.
///
/// ```rust,ignore
/// #[derive(Reflect, ScriptType)]
/// pub struct MyThing(usize);
///
/// #[script_bindings]
/// impl MyThing {
///     fn test(thing: MyThing) -> MyThing { thing }   // as `fn test(thing: V<MyThing>) -> V<MyThing>`
/// }
/// ```
///
/// `#[script_type(from = custom)]` / `#[script_type(into = custom)]` leave `FromArg` / `IntoSink` to a hand-written
/// impl. `#[script_type(bms_bindings_path = "..")]` changes the path of the bindings crate.
pub fn script_type(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    derive::script_type(input.into()).into()
}

#[proc_macro_derive(ScriptData, attributes(script_data))]
/// Plain data, passed to and from scripts **by value**: copied across, never held by reference.
///
/// It is for what crosses the boundary once, i.e. the options of a function, properties, events and results.
/// Data scripts keep and change, or which Rust keeps as state, is a reflected type, which scripts hold references to.
/// A type is one or the other: deriving both `Reflect` and `ScriptData` doesn't compile ("conflicting implementations
/// of trait `ReflectedTypesCannotDeriveScriptData`").
///
/// **A struct with named fields** is a map of its fields, a table in Lua and an object in Rune:
///
/// ```rust,ignore
/// /// How to spawn an enemy
/// #[derive(ScriptData)]
/// #[script_data(namespace = "game")]
/// struct SpawnOptions {
///     name: String,                                        // required
///     speed: Option<Speed>,                                // optional: `None` when left out
///     on_death: Option<FunctionOf<(V<Entity>,)>>,
/// }
///
/// #[script_bindings(remote, in_namespace = "game")]
/// impl GameFunctions {
///     fn spawn(ctxt: FunctionCallContext, options: SpawnOptions) -> Result<V<Entity>, InteropError> { .. }
/// }
/// ```
///
/// ```lua
/// game.spawn({ name = "goblin", speed = 2.5, on_death = function(entity) end })
/// ```
///
/// - **A copy.** The map is converted into the struct when it is passed, and the struct into a new map when it is
///   returned: changing either side afterwards doesn't change the other.
/// - **Fields are arguments.** Each converts like a function argument of its type, and a missing one is its type's
///   `FromArg::missing`, so `Option<T>` fields can be left out. Unknown fields, missing fields without a default and
///   fields of the wrong type are errors naming the field. `nil` fields of returned structs are no entries in Lua.
///   The conversion is `conversions::script_data`, the derive only lists the fields.
/// - **Documented** as a data type of the LAD file (`LadType::Data`) in its `namespace`, the crate defining it unless
///   given: the class of its fields in Lua (`game.SpawnOptions.Fields`), a data type page in the book.
///
/// **An enum whose variants hold one value each** is the value of any of its variants:
///
/// ```rust,ignore
/// #[derive(ScriptData)]
/// enum Speed {
///     Named(ByName<Pace>),                // "Slow" | "Fast"
///     Exact(f32),                         // 2.5
///     Bound(FunctionOf<(), f32>),         // function() return 2.5 end
/// }
/// ```
///
/// - **The first that converts.** A value converts to the first variant whose type converts it, in order, so put the
///   more specific of two types taking the same kind of value first, i.e. names before text.
/// - **Documented** as a data type of the LAD file in its `namespace`, the union of its variants' types: an alias in
///   Lua (`---@alias game.Speed "Slow" | "Fast" | number | fun(): number`), a data type page in the book.
///
/// Implements `FromArg` and `IntoSink`, described as a `ScriptTypeDescriptor::Data`. Not for generic types.
/// `#[script_data(bms_bindings_path = "..")]` changes the path of the bindings crate.
///
/// **Resolved once.** The parts resolve with the type, like the parameters of a function, so converting looks nothing
/// up in the schema.
///
/// **Not recursive.** Data is copied whole, so a data type can't hold itself: a part naming the type (`Vec<Speed>` in
/// `Speed`) is a derive error, and holding itself through another type fails with `E0275` ("overflow evaluating the
/// requirement `<T as FromArg>::Resolved == _`"). Use a reflected type, passed by reference, or `ScriptValue`.
pub fn script_data(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    derive::script_data(input.into()).into()
}

/// Derive macro for generating script bindings from an impl block.
///
/// Generates a registration function with visibility determined by the highest visibility in the impl block.
///
/// Does not support generics.
///
/// Arguments:
/// - `name`: the name to use to suffix the generated function, i.e. `test_fn` will generate `register_test_fn. Defaults to `functions`
/// - `remote`: If true the original impl block will be ignored, and only the function registrations will be generated
/// - `bms_bindings_path`: If set the path to override bms imports, normally only used internally
/// - `unregistered`: If set, will use `new_unregistered` instead of `new` for the namespace builder
/// - `core`: If set, marks the type as `core` using the `MarkAsCore` type data
/// - `significant`: If set, marks the type as `significant` using the `MarkAsSignificant` type data
/// - `namespace`: If set, puts the type in the given script namespace instead of the one named after its crate, using the `ScriptNamespace` type data. If the type is already in another namespace a warning is logged and the first one wins
/// - `use_dummy_registry`: If true will register into the [`bevy_mod_scripting_bindings::function::DummyScriptFunctionRegistry`] instead of the full one. This is useful for documenting functions without actually making them available, if you're exposing them another way.
///
/// It is encouraged to place `significant` markers on your own types, for the purposes of documentation generation.
///
/// # Functions in a namespace
///
/// Functions which don't belong to a type go into a script namespace with `in_namespace`, which scripts reach with
/// `import_namespace`. The impl's type is a marker naming them, it never becomes a script type:
///
/// ```rust,ignore
/// /// Game helpers
/// pub enum GameFunctions {}
///
/// #[script_bindings(name = "game_functions", in_namespace = "my_game")]
/// impl GameFunctions {
///     /// `import_namespace("my_game").spawn_enemy(5)` in scripts
///     fn spawn_enemy(ctxt: FunctionCallContext, hp: usize) -> Result<(), InteropError> { .. }
/// }
/// ```
///
/// # Groups
///
/// Functions on every type a predicate accepts, like a blanket impl, with `on_types`, `on_values` or `on_variants`.
/// The impl's type is a marker naming the group, its doc comment the group's docs. A type's own members win over its
/// groups', and two groups giving one type the same name is an error when the schema is frozen:
///
/// ```rust,ignore
/// /// Functions on every asset type: `Image.load(path)`
/// pub enum AssetFunctions {}
///
/// #[script_bindings(name = "asset_functions", on_types(applies_to = ReflectAsset))]
/// impl AssetFunctions {
///     fn load(ctxt: FunctionCallContext, asset_type: TypeOf<A>, path: String) -> Result<ValueOf<Handle<A>>, InteropError> { .. }
/// }
/// ```
///
/// - `on_types`: called on the type, bound to it as the first argument (`Image.load(p)` is `load(Image, p)`)
/// - `on_values`: called on values, as methods (`v:push(x)`)
/// - `on_variants`: called on variants, bound to them (`Shape.Rect.new{..}` is `new(Shape.Rect, {..})`)
/// - `applies_to = TypeData`: the types with that type data; `applies_if = path::to::fn`: the types a
///   `fn(&TypeRegistration) -> bool` accepts; neither: every type
#[proc_macro_attribute]
pub fn script_bindings(
    args: proc_macro::TokenStream,
    input: proc_macro::TokenStream,
) -> proc_macro::TokenStream {
    derive::script_bindings(args, input)
}

/// Declares a `#[repr(C)]` overlay over a foreign type and verifies it at compile time.
/// Use through `bevy_mod_scripting_ffi::unsafe_c_overlay!`, which documents the safety contract.
#[proc_macro]
pub fn unsafe_c_overlay(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    derive::unsafe_c_overlay(input.into()).into()
}

/// Derive macro for generating `Debug` implementations which include type information.
/// Uses the `DebugWithTypeInfoBuilder` trait from `bevy_mod_scripting_display` to
/// generate the debug output.
///
/// Works the same way as the standard `Debug` derive macro, but delegates to
/// `WithTypeInfo` adapters for fields, entries and keys/values.
#[proc_macro_derive(DebugWithTypeInfo, attributes(debug_with_type_info))]
pub fn debug_with_type_info_derive(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    derive::debug_with_type_info(input)
}
