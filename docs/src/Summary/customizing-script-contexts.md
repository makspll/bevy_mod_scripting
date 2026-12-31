# Customizing Contexts

Most of the time, [registering script functions](./controlling-script-bindings.md) is all you need: they work in every language, and show up in the generated docs. For anything else, scripting plugins take initializers which run on each [context](./contexts.md) or runtime:

| Initializer | Runs |
|---|---|
| `add_context_initializer` | Once a context is created, and when its script is reloaded, before any callbacks |
| `add_context_pre_handling_initializer` | Before every callback, and on load and reload |
| `add_runtime_initializer` | Once, on the runtime shared by all contexts |

Initializers are plain functions (`fn` pointers), so they can't capture variables.

## Context initializers

i.e. setting some globals for every Lua script:

```rust,ignore
let plugin = LuaScriptingPlugin::default().add_context_initializer(|_attachment, context| {
    context.set_global("MAX_ENEMIES", 10)?;
    context.set_function("double", |x: f64| x * 2.0)?;
    context.exec("setup.lua", b"function is_full(count) return count >= MAX_ENEMIES end")
});

app.add_plugins(plugin);
```

A Lua context is a `LuaVM`. Values are converted like those of [functions](./controlling-script-bindings.md): anything a function can return can be given to scripts, and anything it can take can be read, with `ScriptValue` for any value.

| Method | Does |
|---|---|
| `set_global(name, value)`, `global::<T>(name)` | sets or reads a global, `()` removes it |
| `set_function(name, function)` | gives scripts a Rust function. Unlike registered ones, it's only in this context, and not in the docs |
| `call_global::<T>(name, args)` | calls a global function, a tuple is several arguments |
| `exec(name, code)`, `eval::<T>(name, code)` | runs Lua code, `eval` returns its result |
| `set_memory_limit(bytes)`, `used_memory()`, `collect_garbage()` | the memory of Lua |
| `set_time_limit(duration)`, `set_interrupt(callback)` | stops scripts which run for too long, see [CPU time](#cpu-time) |

## Pre handling initializers

These receive the attachment of the script about to run, i.e. to give scripts on entities less memory:

```rust,ignore
app.add_plugins(LuaScriptingPlugin::default().add_context_pre_handling_initializer(
    |attachment, context| {
        let is_on_entity = matches!(attachment, ScriptAttachment::EntityScript(..));
        context.set_memory_limit(is_on_entity.then_some(1024 * 1024));
        Ok(())
    },
));
```

## Sandboxing

Scripts can't break memory safety, and only reach what they are given:

| | Lua | Rune |
|---|---|---|
| Files, processes, native modules | no, unless you allow it | no |
| Loading code | `load`, source code only | no |
| The world | what the registered functions reach | the same |
| Memory | unlimited, unless you call `set_memory_limit`. Functions from Rust can go over the limit | unlimited |
| CPU | unlimited, unless you call `set_time_limit`: `while true do end` hangs the app | unlimited |

Of Lua's own globals, scripts only get the ones in `LuaGlobals`. By default:

- `_VERSION`, `assert`, `error`, `getmetatable`, `ipairs`, `next`, `pairs`, `pcall`, `print`, `rawequal`, `rawget`, `rawset`, `select`, `setmetatable` (without `__gc`), `tonumber`, `tostring`, `type`, `xpcall`
- the libraries `coroutine`, `math`, `string`, `table`, and of `os` only `clock`, `date`, `difftime` and `time`
- if the Lua version has them: `load`, `loadstring`, `rawlen`, `typeof`, `unpack`, and the libraries `bit`, `bit32`, `buffer`, `utf8` and `vector`

Take away or allow others in the plugin:

```rust,ignore
let mut plugin = LuaScriptingPlugin::default();
plugin.globals = plugin.globals.deny("load").deny("print");
// SAFETY: all scripts of this app are trusted
plugin.globals = unsafe { plugin.globals.allow("io") };
```

`allow` is unsafe, as `io`, `debug`, `package` and others can be used to break memory safety. To take away a part of a library, use a context initializer: `context.exec("sandbox.lua", b"string.dump = nil")`.

To use such globals without giving them to scripts, run your own code outside of the sandbox. It gets the globals of scripts, and then your arguments. What it returns is the result, i.e. a table as a struct with `#[derive(ScriptData)]`:

```rust,ignore
LuaScriptingPlugin::default().add_context_initializer(|_attachment, context| {
    let setup = br#"
        local env, options = ...
        env.LANGUAGE = os.getenv("LANG") or options.language
        return { home = os.getenv("HOME") }
    "#;
    let options = HashMap::from([("language", "en")]);
    // SAFETY: scripts get nothing they could break memory safety with
    let paths: Paths = unsafe { context.exec_unsandboxed("setup.lua", setup, options) }?;
    Ok(())
});
```

This code has its own globals and its own copy of every library, so a script which replaces `string.format` only changes its own. The exception are functions you give to scripts, like `function env.f(s) .. end`: when a script calls them, strings have the methods of the script. Write `string.format(s)` rather than `s:format()` in those.

Scripts sharing a [context](./contexts.md) share its globals, so give scripts you don't trust their own.

### Trusted scripts

If you trust every script, give them all of Lua:

```rust,ignore
let mut plugin = LuaScriptingPlugin::default();
// SAFETY: all scripts of this app are trusted
plugin.globals = unsafe { LuaGlobals::unrestricted() };
```

Only `setmetatable` still rejects `__gc`, as Lua calls finalisers in the middle of Rust functions.

### CPU time

Scripts which run for too long can be stopped, with an error they can't catch:

```rust,ignore
LuaScriptingPlugin::default().add_context_initializer(|_attachment, context| {
    // for each callback, and for loading the script
    context.set_time_limit(Some(Duration::from_millis(5)));
    context.set_memory_limit(Some(16 * 1024 * 1024));
    Ok(())
});
```

`set_interrupt` takes a callback instead, which decides itself whether to stop the script.

- Scripts with a limit run slower, tight loops take up to 3 times as long. LuaJIT doesn't compile them then, which can take over 25 times as long.
- Functions from Rust aren't interrupted, and count towards the limit.
- Functions of Lua itself aren't interrupted either. Most are fast, but a script can make some run forever, i.e. `string.rep("", 1e18)`.

The default sandbox only keeps scripts from breaking memory safety. If they could also try to hang your app, enable the feature `lua_strict_sandbox`, which restricts the functions that can get around a time limit:

| Function | With `lua_strict_sandbox` |
|---|---|
| `string.find`, `match`, `gmatch`, `gsub` | an error if the pattern could take too long in a string this long. The more `*`, `+` and `-` it has, the shorter the string has to be. Luau can interrupt patterns, there this is only for plain text, and `string.split` |
| `table.insert`, `remove`, `sort`, `concat` | an error for tables with a `__len` (Lua 5.2 to 5.4) |
| `table.concat`, `move`, `insert` | an error for ranges far larger than the table |
| `string.rep`, `table.sort` | the same, but can't run forever |

## Runtime initializers

Some languages have a `runtime`, shared by all contexts, which is customized with `add_runtime_initializer(|runtime| { ... })`. Lua's runtime type is `()`, as each context has its own VM.

## Accessing the world

During initializers, the world is available through the `ThreadWorldContainer` thread local:

```rust,ignore
LuaScriptingPlugin::default().add_context_initializer(|_attachment, _context| {
    let world = ThreadWorldContainer::try_get_context()?.world;
    world.with_resource(|res: &MyResource| println!("My resource: {res:?}"))?;
    Ok(())
});
```
