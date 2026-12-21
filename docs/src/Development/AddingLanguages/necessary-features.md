# Necessary Features

In order for a language to be called "implemented" in BMS, it needs to support the following features.

## Values

Every `ScriptValue` variant needs a counterpart in the language, in both directions. Two of them are handles rather than data:
- `ScriptValue::Reference`: a reference to a reflected value, usually a userdata/custom type wrapping `ReflectReference`.
- `ScriptValue::Type`: a type itself, i.e. what scripts use to reach a type's static members. It carries only a `TypeId` and never allocates.

Every context gets the builtins as globals, nothing else: `bevy_mod_scripting_bindings::builtins::builtins()` (`import_namespace`, `export_namespace`) plus the language's own `register_callback`:

```rust,ignore
for (name, function) in builtins() {
    context.globals().set(name, LuaScriptValue::from(ScriptValue::Function(function)))?;
}
```

Script handlers, loaders etc. must be implemented such that the `ThreadWorldContainer` is set for every interaction with script contexts, or anywhere else it might be needed.

## Typed calls

A language calls every function with `DynamicScriptFunction::call_with` (see `bevy_mod_scripting_bindings::native`), passing:
- an `ArgSource` over its own values: numbers and booleans as they are, and any argument converted to a `ScriptValue` (the slow path)
- a `ReturnSink`, which receives numbers, booleans or `ScriptValue`s

`DynamicScriptFunctionMut` converts into a `DynamicScriptFunction` (`.into()`), so both are called the same way.

## Dispatching to Rust

All lookup rules live in `bevy_mod_scripting_bindings::dispatch`; a language maps its operators and metamethods onto it, and converts the values:

| Script operation | `dispatch` function |
|---|---|
| `v.name`, `v[key]` | `index`, returns `Member::Method` or `Member::Static` |
| `v.name = x` | `set_index` |
| `Type.name` on a `ScriptValue::Type` | `static_index` |
| `v + x`, `-`, `*`, `/`, `%`, `^`, `==`, `<` | `binary` with the matching `ScriptOperatorNames` (dispatches to `add`, `sub`, `mul`, `div`, `rem`, `pow`, `eq`, `lt`) |
| `2 * v` (value on the right) | `binary` too, which calls the operator's reflected function (`mul`, `rsub`, ...) |
| `-v` | `unary` with `Negation` (`neg`) |
| `#v` | `len` (lists directly, references through `len`) |
| iteration | `iter`, returns a function to call until it returns `ScriptValue::Unit` |
| printing | `display` / `debug` |

### Receivers

`index` returns functions which are called on the indexed value as `Member::Method`, without the value bound to them. Delivering the receiver is the language's job:
- Lua passes it with its colon syntax, `v:length()`, so the function is returned as is.
- Rune has method syntax, but resolves `v.name` by a table fixed when its context is built, so every identifier in the script is registered when it is compiled (and `v["name"]` always works), see `bevy_mod_scripting_rune::types`. The receiver is passed to the function as the first argument.

### Static members

Every member lookup is one call, `lookup(schema, on, name)`, over tables flattened when the functions are frozen:

| `on` | finds, in order |
|------|-----------------|
| `LookupOn::Value(t)` | the type's own methods, then those of value groups |
| `LookupOn::Type(t)` (`ScriptValue::Type`) | the type's own functions, its variants, then the functions of type groups |
| `LookupOn::Variant(v)` (`ScriptValue::Variant`) | the functions of variant groups |

A group function comes back as `ScriptMember::Shared { function, bound }`: call it with `call_bound(function, frame, bound, args, sink)`, which passes the type or variant as its first argument, so `Image.load(path)` and `Shape.Rect.new{}` are plain calls in the script.
