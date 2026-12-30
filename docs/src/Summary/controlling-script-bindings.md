# Controlling Script Bindings

A **binding** is anything a script can access to communicate with your Rust code, i.e. binding `script` code to `rust` code. Bindings are written once in Rust, and work in every supported language.

Functions are registered on a type or a namespace, see [where functions can live](#where-functions-can-live). Scripts reach them through [namespaces](../ScriptingReference/namespaces.md).

## Dynamic Functions

Everything callable by scripts must first be registered in the dynamic function registry. Notably we do not make use of the normal bevy function registry to improve performance and usability. This means you cannot call just any function.

Register functions and types while building the app. They're frozen into the `ScriptSchema` in the `FreezeScriptSchema` schedule, before every other startup schedule. For anything only known by then, add a system to that schedule:

```rust,ignore
app.add_systems(
    FreezeScriptSchema,
    register_functions.before(ScriptingSystemSet::FreezeSchema),
);
```

In order for a function to be callable by a script, each argument must implement `FromArg` (or be a `CallParam`, i.e. `R<T>`, `M<T>`, `Union<..>`, `FunctionCallContext`), and each return type `IntoSink`.

These traits are implemented for primitives, but if you want to interact with one of your `Reflect` implementing types, you will need to use one of `R<T>`, `M<T>` or `V<T>` wrappers in place of `&T`, `&mut T` and `T` respectively.

These wrappers enable us to safely interact with bevy, and claim any necessary access on `Resources`, `Components` or `Allocations`. The types a function uses are resolved against the schema once, when the function registry is frozen, so there is nothing to register by hand.

## Registering Script Functions

Registering functions can be done via the `NamespaceBuilder` like below:

```rust,ignore
    NamespaceBuilder::<MyType>::new(&mut world)
        .register(
            "hello_world",
            |_self: R<MyType>, s: String| {
                println!("{s}")
            },
        );

    // names the functions, see "where functions can live"
    pub enum MyGameFunctions {}

    NamespaceBuilder::<MyGameFunctions>::in_namespace(&mut world, "my_game")
        .register(
            "hello_world2",
            |s: String| {
                println!("{s}")
            },
        );
```

This will allow you to call this function within Lua like so:

```lua
my_type:hello_world("hi from method!")
import_namespace("my_game").hello_world2("hi from my_game!")
```

`new` also registers the type in the type registry. Functions can also be shared by many types, see [function groups](#function-groups).

## Macros

The above is a bit tedious, so instead you can use the `script_bindings` macro, which applies to impl blocks like so:

```rust,ignore
#[script_bindings(name = "test_fn")]
impl TestStruct {
    /// My docs !!
    /// 
    /// Arguments:
    /// * `_self` - the first argument
    /// * `arg1` - the second argument
    /// Returns:
    /// * `return` - nothing
    fn test_fn(_self: R<TestStruct>, mut arg1: usize) {}
}


pub fn main() {
    let mut app = App::new();
    register_test_fn(app.world_mut())
}
```

Note the documentation will automatically be picked up and stored for the purposes of reflection and documentation generation, including argument/return type specific docs.

## Deriving ScriptType

Generally all reflect types are wrapped in: `R<T>` `V<T>` or `M<T>` when writing script bindings. However some types may opt in to implement `FromArg` or `IntoSink` directly.

The most trivial way to allow your type to be used directly in bindings is to apply derive macros like so:

```rust
#[derive(Reflect, ScriptType)]
pub struct MyThing(usize);


#[script_bindings]
impl MyThing {
    // Can now be used directly without V<> wrapper, acts exactly like V<MyThing>
    pub fn test(thing: MyThing) -> MyThing {
        thing
    }
}
```

`ScriptType` implements `FromArg` and `IntoSink` by forwarding to `V<Self>`, so the type converts and is documented exactly like `V<Self>`.

If you wish to customize one of the conversions, write that impl by hand and use `#[script_type(from = custom)]` or `#[script_type(into = custom)]`. This skips the generated impl.

Plain data which isn't reflected, i.e. the options of a function, derives `ScriptData` instead, and is passed as a table of its fields. See [the custom conversions example](https://github.com/makspll/bevy_mod_scripting/blob/main/examples/custom_conversions.rs) for more information.

## Context Arguments

Each script function call always receives an additional context argument: `FunctionCallContext`.
You can opt-in to receive this argument in your own function definitions by adding it as the first argument.

The context contains requests from the caller to your function, such as "I am calling you from a 1-indexed array system, please convert the index first", This argument is only relevant if you're targeting multiple languages.

It also allows you to retrieve the world via `FunctionCallContext::world()`.

You can use this as follows:

```rust,ignore
    NamespaceBuilder::<MyType>::new(&mut world)
        .register(
            "hello_world",
            |ctx: FunctionCallContext, _self: R<MyType>, s: String| {
                let world = ctx.world()?;
                let should_use_0_indexing = ctx.convert_to_0_indexed();
                println!("{should_use_0_indexing} {s}");
                Ok::<_, InteropError>(())
            },
        );
```

## Dynamic Arguments

To accept any kind of value, i.e. numbers or strings alike, take `ScriptValue` arguments:

```rust,ignore
    NamespaceBuilder::<MyGameFunctions>::in_namespace(&mut world, "my_game")
        .register(
            "is_integer",
            |s: ScriptValue| {
                match s {
                    ScriptValue::Integer(i) => true,
                    _ => false
                }
            },
        );
```

You can treat return values similarly. To accept a reference of any type while keeping it typed in the docs, see [Generics](#generics). To accept callbacks, names or tables of options, see [Typed arguments](#typed-arguments).

## Typed arguments

These wrappers and derives keep the exact type of arguments which aren't reflected values, in the book and the Lua language server files:

```rust,ignore
/// Spawns an enemy
#[derive(ScriptData)]
#[script_data(namespace = "game")]
struct SpawnOptions {
    name: String,
    speed: Option<Speed>,                                   // optional
    on_death: Option<FunctionOf<(V<Entity>,)>>,
}

#[derive(ScriptData)]
#[script_data(namespace = "game")]
enum Speed {
    Named(ByName<Pace>),     // "Slow" | "Fast", for `enum Pace { Slow, Fast }`
    Exact(f32),              // 2.5
}

#[script_bindings(in_namespace = "game")]
impl GameFunctions {
    fn spawn(ctxt: FunctionCallContext, options: SpawnOptions) -> Result<V<Entity>, InteropError> { .. }
}
```

```lua
game.spawn({ name = "goblin", speed = "Fast", on_death = function(entity) end })   -- `entity` is an ecs.Entity
game.spawn({ name = "goblin", sped = 2 })      -- flagged by the language server, an error at runtime
```

| | scripts pass | documented as |
|---|---|---|
| `FunctionOf<(A, B), R>` | a function, which is an `Arc<dyn Callable>` in Rust | `fun(arg1: A, arg2: B): R` |
| `ByName<E>` | a unit variant of the reflected enum `E` by its name as in Rust, or a reference to an `E` | `"Slow" \| "Fast"` |
| `#[derive(ScriptData)]` struct | a map of its fields: a table in Lua, an object in Rune | the class of its fields, a data type in the book |
| `#[derive(ScriptData)]` enum | the value of any variant, each holding one value: the first variant whose type converts it | an alias of the union of the variants' types (`game.Speed`), a data type in the book |

`ScriptData` is plain data, **copied** across: a struct is read from the map when passed and written to a new map when returned, so changing one doesn't change the other. Use it for what crosses once (options, properties, events, results). Use a reflected type for what scripts hold a handle to, or Rust keeps as state. A type is one or the other: deriving both `Reflect` and `ScriptData` doesn't compile.

Each field converts like a function argument of its type. A missing field takes its type's default, so `Option<T>` fields can be left out. Unknown fields, missing fields without a default and mistyped fields are errors naming the field.

An enum's variants are tried in order, so put the more specific of two types taking the same kind of value first, i.e. `ByName` before `String`.

`Union<A, B>` tries its types in order too. It is a whole parameter, so it may borrow: `Union<R<Quat>, R<Vec3>>`. Inside other types and in return values use `UnionV<A, B>`, which holds values.

## Generics

Reflection only knows concrete types (`Handle<Image>`, `Time<Virtual>`), so generic signatures and types use **markers** standing for their parameters: `A`, `B` and `C`, from `bevy_mod_scripting::bindings::function::generics`. Markers only change the documentation and the Lua language server files, the values are references at runtime.

> [!NOTE]
> The markers are real types: `A` is a reflected unit struct implementing `Asset`, `Default`, `Clone` and the other traits generic parameters are usually bounded by, so `Handle<A>` and `Time<A>` are real types too. A `Handle<Image>` is not a `Handle<A>`, so `V<Handle<A>>`, which copies the value out, can't receive one. Use `ValueOf<Handle<A>>`. See the [`A` API docs](https://docs.rs/bevy_mod_scripting_bindings/latest/bevy_mod_scripting_bindings/function/generics/struct.A.html).

### Generic functions

Two wrappers carry the markers in signatures:

- `ValueOf<T, R>`: a value converted as `R`, a `ReflectReference` unless given, documented as a `T`.
- `TypeOf<R, A>`: a type argument converted as `R`, documented as the parameter `A`.

Scripts pass types as themselves (`Transform`, as `import_namespace` gives it). Take them as:

| Param | Accepts |
|-------|---------|
| `TypeIndex` | any type |
| `ComponentType` | a component: a Rust one, or one registered by a script (`register_new_component` returns it) |
| `ResourceType` | a resource |
| `BundleType` | a type with `#[reflect(Bundle)]` |

Using the same marker ties them together, so `get_component` returns a value of the type it is given:

```rust,ignore
fn get_component(
    ctxt: FunctionCallContext,
    entity: V<Entity>,
    registration: TypeOf<ComponentType, A>,
) -> Result<Option<ValueOf<A>>, InteropError>
```

```lua
local bms = import_namespace("bms")
local world = import_namespace("bms.world")
local Transform = import_namespace("transform").Transform

local transform = world.get_component(assert(bms.current_entity()), Transform) -- typed as a Transform
print(transform)
```

A marker can also stand inside a type, i.e. `ValueOf<Handle<A>>` accepts the handle of any asset type, see [References](../ScriptingReference/references.md#references-in-rust).

For values which aren't references, give the conversion: `ValueOf<A, ScriptValue>` takes any value, typed as whatever the script passed:

```rust,ignore
// with `MyBox` declared as a generic type (see below): `boxed(5)` is a `MyBox<integer>`
fn boxed(initial: ValueOf<A, ScriptValue>) -> V<MyBox<A>> { .. }
```

### Generic types

Instantiations of a generic type would be documented as unrelated types. Declare the generic type from your plugin, instantiated with markers, with its namespace, parameter names and docs:

```rust,ignore
use bevy_mod_scripting::bindings::function::generics::{A, GenericTypesAppExt};

app.register_generic_type::<Time<A>>("time", &["T"], "A clock, i.e. `Time<Virtual>`.");
```

Fields of type `A` are then documented as being of the parameter `T`, and instantiations as `Time<T>` applied to their arguments. Further parameters use `B` and `C` (`Hashed<A, B>`). A parameter with bounds the markers don't satisfy gets a marker of its own:

```rust,ignore
bevy_mod_scripting::bindings::generic_marker! {
    /// Stands for the material of `MyMaterialHolder<M>`
    pub struct M;
}
impl MyMaterial for M {}

app.register_type::<M>()
    .register_generic_type::<MyMaterialHolder<M>>("my_crate", &["M"], "...");
```

## Fallible functions

Functions return `Result<T, InteropError>` to raise an error in the script. `InteropError::str` and `InteropError::string` make one from a message, `InteropError::external` wraps any other error.

If the script doesn't catch it, the error reaches Rust again as it was, and `location()` of the `InteropError` or `ScriptError` says where the script called the function (Lua only). Scripts which catch it get its text with `tostring(err)`.

## Reserved Functions

There are a few reserved functions that you can override by registering them on a specific type:

| Function Name | Description | Overridable? | Has Default Implementation? |
|---------------|-------------| ------------ | --------------------------- |
| get | a getter function, used for indexing into a type | no | yes |
| set | a setter function, used for setting a value on a type | no | yes |
| sub | a subtraction function, used for subtracting two values | yes | no |
| add | an addition function, used for adding two values | yes | no |
| mul | a multiplication function, used for multiplying two values | yes | no |
| div | a division function, used for dividing two values | yes | no |
| rem | a remainder function, used for getting the remainder of two values | yes | no |
| neg | a negation function, used for negating a value | yes | no |
| pow | a power function, used for raising a value to a power | yes | no | 
| rsub, rdiv, rrem, rpow | the reflected `sub`, `div`, `rem` and `pow`, called on the right operand when the left one is not a value, i.e. `1 - v` calls `rsub(v, 1)`. `add` and `mul` are called with their operands swapped instead | yes | no |
| eq | an equality function, used for checking if two values are equal | yes | no |
| lt | a less than function, used for checking if a value is less than another | yes | no |
| iter | an iterator function, used for iterating over a value | no | yes |
| display | a display function, used for pretty printing values | no\* | yes |
| debug | a display function, used for displaying the internals of a value | no\* | yes |

\* - You can register an instance of `ReflectDisplayWithTypeInfo` type data on `Reflect` implementing types to override their printing behavior

In this context `overridable` indicates whether language implementations will look for a specific function on your type before the ones of the value groups below.

### Where functions can live

The type in the `impl` block you apply `script_bindings` to (or the one passed to `NamespaceBuilder`) decides where the functions are available:

| `script_bindings` on | Available on | Receives |
|----------------------|--------------|----------|
| `impl MyType` | `MyType` values and the `MyType` type, as imported from its namespace | whatever you declare |
| `impl Marker`, `in_namespace = "my_game"` | the namespace, i.e. `import_namespace("my_game")` | whatever you declare |
| `impl Marker`, `on_values` | every value of the types the group applies to, after their own functions | the value (`ReflectReference`) |
| `impl Marker`, `on_types` | every type the group applies to, after its own functions and variants | the type (`TypeIndex`), filled in automatically |
| `impl Marker`, `on_variants` | every variant of the enums the group applies to | the variant (`EnumVariantRef`), filled in automatically |

The marker is any type of yours naming the functions, i.e. `pub enum AssetFunctions {}`; it never becomes a script type.

### Function groups

A group is a set of functions shared by many types. Which types is up to the group: all of them, those with some type data, or a predicate of yours:

```rust,ignore
pub enum AssetFunctions {}

#[script_bindings(on_types(applies_to = ReflectAsset))]
impl AssetFunctions {
    fn load(ctxt: FunctionCallContext, asset_type: TypeOf<TypeIndex, A>, path: String) -> Result<ValueOf<Handle<A>>, InteropError> { .. }
}

fn is_list(registration: &TypeRegistration) -> bool { .. }

#[script_bindings(on_values(applies_if = is_list))]
impl ListFunctions {
    fn push(ctxt: FunctionCallContext, list: ReflectReference, value: ScriptValue) -> Result<(), InteropError> { .. }
}
```

```lua
local Image = import_namespace("image").Image
local handle = Image.load("icon.png")
```

The functions of groups are put into each type's table when the functions are frozen, so a call finds them as fast as the type's own.
A function registered on the type itself always takes priority, i.e. a custom `new`. Two groups giving one type the same name is an error at freeze.

The `new` constructor is a group, see [Constructing Arbitrary Types](../ScriptingReference/constructing-arbitrary-types.md). Types scripts don't make, such as handles the runtime gives out, opt out with `#[reflect(NoConstructor)]` (`ReflectNoConstructor`).

#### Signatures which depend on the type

A group function's signature can refer to the type it is bound to, using the placeholder types `BoundValue` (a value of the type) and `BoundFields` (a table of the type's fields).
Wherever the function is bound to a type, these are replaced with the type, so the documentation and the Lua language server files show, for example, `MyStruct.new(payload: MyStruct.Fields): MyStruct` rather than a generic table and reference.
The same placeholders work for groups on variants, which are bound to each variant of each enum when the LAD file is built (as functions in the `Variant` namespace). Placeholders left unbound are documented as what they are at runtime, a `ReflectReference` and a table.

The enum variants of a type are also available on the type, i.e. `MyEnum.Variant`, after its own functions.


## Namespace members

Each type registered with the type registry is an entry in the table `import_namespace` returns for its [namespace](../ScriptingReference/namespaces.md), i.e. `import_namespace("math").Vec3`.

Functions which don't belong to a type are members of a namespace, declared on a marker of yours with `in_namespace`:

```rust,ignore
pub enum MyGameFunctions {}

#[script_bindings(in_namespace = "my_game")]
impl MyGameFunctions {
    fn spawn_enemy(health: f32) { /* ... */ }
}
```

```lua
local my_game = import_namespace("my_game")
my_game.spawn_enemy(5.0)
```

Values are registered per namespace with `AppScriptNamespaceMembers::register_value`, and are made each time the namespace is imported.

The only globals are the builtins: `import_namespace`, `export_namespace` and `register_callback`. The world's functions are a namespace: `import_namespace("bms.world")`.

Types are not globals, which keeps types with the same name from shadowing each other. Use the `filter` of `CoreScriptGlobalsPlugin` to choose which types scripts can look up by name.