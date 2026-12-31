# Necessary Features

In order for a language to be called "implemented" in BMS, it needs to support the following features.

## Values

Every `ScriptValue` variant needs a counterpart in the language, in both directions. Two of them are handles rather than data:
- `ScriptValue::Reference`: a reference to a reflected value, usually a userdata/custom type wrapping `ReflectReference`.
- `ScriptValue::Type` and `ScriptValue::Variant`: a type or a variant of an enum itself, i.e. what scripts use to reach static members. They carry only indices and never allocate.

Every context gets the builtins as globals (`import_namespace`, `export_namespace`), plus the language's own `register_callback`, and nothing else:

```rust,ignore
for (name, function) in script_schema.functions.in_scope(&FunctionScope::Builtin) {
    // make `function` callable, and set it as the global `name`
}
```

Script handlers, loaders etc. must be implemented such that the `ThreadWorldContainer` is set for every interaction with script contexts, or anywhere else it might be needed.

## Calling functions

Every function is a `Callable`, called with a frame, a view of its arguments and a sink for what it returns:

```rust,ignore
function.call(&frame, &args, &mut sink)?;
```

Make the `Frame` with `ScriptSchema::frame(world, language)`. The language implements the rest over its own values, so nothing is converted to a `ScriptValue` on the way:

| Trait | Implemented for |
|---|---|
| `Args` | the arguments of a call, lent one at a time as an `Arg` |
| `ArgTable` | a table (or list, object) passed as an argument |
| `ArgFunction` | a function passed as an argument |
| `Sink` | what a function returns |
| `Callable` | the language's own functions, when Rust keeps and calls them |

## Dispatching to Rust

A language maps its operators and metamethods onto these:

| Script operation | Rust |
|---|---|
| `v.name`, `v[key]` | `index(frame, reference, key)`: an `Indexed::Function` is a method, an `Indexed::Value` is read with `frame.reprs()?.get(..)` |
| `v.name = x` | `index`, then `frame.reprs()?.set(..)` |
| `Type.name`, `Type.Variant.name` | `lookup`, see [static members](#static-members) |
| `v + x`, `-`, `*`, `/`, `%`, `^`, `==`, `<`, `-v`, `#v` | the value's function named by `ScriptOperatorNames::script_function_name` (`add`, `sub`, `mul`, `div`, `rem`, `pow`, `eq`, `lt`, `neg`, `len`) |
| `2 * v` (value on the right) | the one named by `reflected_script_function_name` (`mul`, `rsub`, ...), called with the operands swapped |
| iteration | the value's `iter`, which returns a function to call until it returns nothing |
| printing | the value's `display` / `debug` |

A value's function is found with `lookup(script_schema, LookupOn::Value(type_index), name)`.

### Receivers

`index` returns methods without the value bound to them. Delivering the receiver is the language's job:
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
