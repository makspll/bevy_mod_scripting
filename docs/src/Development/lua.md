# The Lua Plugin

How `bevy_mod_scripting_lua` works inside. It uses Lua's C API through [`mlua-sys`](https://docs.rs/mlua-sys), and is built for one Lua version at a time.

| Where | What |
|-------|------|
| `lib.rs` | the plugin: loads and reloads scripts, runs their callbacks |
| `vm.rs` | `LuaVM`, the context of a script. Its allocator, and `VmData`: what functions know about the running script |
| `user.rs` | what users can do with a `LuaVM`: globals, functions, running code. Safe, but for `exec_unsandboxed` |
| `function.rs` | `LuaFunction`, a script's function kept by Rust, and `register_callback` |
| `globals.rs` | `LuaGlobals`, what scripts can use |
| `interrupts.rs` | `Interrupts`: when to stop a script which runs for too long |
| `stack/` | everything that touches Lua's stack, a file per topic. These functions start with `lua_`, and say what they pop, push and raise as `[-o, +p, x]`, see `stack/mod.rs` |

In the diagrams, metatables are purple and core is green.

## A call into a script, and back

```mermaid
flowchart TB
    subgraph into ["Rust calls Lua"]
        direction LR
        event["event, system<br/>or export"] --> core["core enters the script<br/><i>re-entry check, lock, world</i>"]:::core
        core --> push["arguments pushed<br/><i>lua_push_arg</i>"]
        push --> pcall["lua_pcall<br/><i>run_script</i>"]
        pcall -- "ok" --> result["result written to the Sink"]
        pcall -- "error" --> error["InteropError,<br/>with a traceback"]
    end
    subgraph out ["Lua calls Rust, in lua_run"]
        direction LR
        entry["lua_call_callable<br/><i>the Callable is its upvalue</i>"] --> lend["arguments lent as Arg<br/><i>StackArgs</i>"]
        lend --> run["Callable::call"]
        run -- "results" --> sink["pushed in place<br/><i>StackSink</i>"]
        run -- "error or panic" --> raise["raised in the script<br/><i>lua_error</i>"]
    end
    into <-- "the script calls a function,<br/>which returns or raises" --> out
    classDef core stroke:#2e9e5b,stroke-width:3px
```

While a script runs, allocations over the memory limit raise an error. While Rust runs, there is no limit (`outside_script`).

A function a script gave to Rust, a `LuaFunction`, can be called at any time:

```mermaid
flowchart LR
    kept["LuaFunction::call"] --> entered{"is its VM entered<br/>on this thread?"}
    entered -- "yes, the script waits<br/>for the code calling it" --> here["lua_call_kept<br/><i>on VmData::state</i>"]
    entered -- "no" --> exclusive{"is the world<br/>exclusive?"}
    exclusive -- "yes" --> core["core enters<br/>the script"]:::core --> here
    exclusive -- "no" --> refused["error: another system<br/>could be running it"]
    classDef core stroke:#2e9e5b,stroke-width:3px
```

Functions it calls get the world of its caller, from the `Frame` passed to `call`.

## Values

| Rust | Lua | Rust to Lua | Lua to Rust |
|------|-----|-------------|-------------|
| numbers, `bool`, `()` | number, boolean, nil | pushed | read |
| `String` | string | copied | borrowed, copied if Rust keeps it |
| lists, maps | table | filled in place | read entry by entry, when asked for |
| `ReflectReference` | userdata owning it | moved | borrowed |
| type, enum variant | userdata with its index | made once per VM | copied |
| `Callable` | C function, with a userdata owning it as upvalue | moved | like any function |
| function of a script | itself | looked up in the registry | called during the call, or kept in the registry |
| `FunctionError` | userdata owning it | raised | as it was when it leaves the script, its text as an argument |

## Metatables

Lua only knows that something is userdata. What is in ours is known from a *mark* in the metatable: a key which is the address of a static, like `[&REFERENCES]`, which scripts can't make. They can't reach these metatables either, as `__metatable = false` hides them.

### References

All references to values of one type share a metatable, made when the first one is pushed:

```mermaid
flowchart LR
    v["<b>v</b><br/>userdata owning<br/>a ReflectReference"] -- "metatable" --> meta["<b>metatable of all<br/>Vec3 references</b><br/>__index<br/>__newindex<br/>__sub, __eq, ..<br/>__gc = drops v<br/>__name = 'Vec3'<br/>__metatable = false<br/>[&REFERENCES] = true"]:::meta
    registry["registry[&REFERENCES]<br/>[type index]"] --> meta
    meta -- "__index" --> index["<b>lua_index_reference</b><br/>1. looks in the methods<br/>2. else reads the field<br/>in the world"]
    index -- "upvalue" --> methods["<b>methods</b><br/>length = function<br/>clone = function"]
    meta -- "__newindex" --> set["<b>lua_set_reference_field</b><br/>writes the field in the world"]
    meta -- "__sub" --> operate["<b>lua_operate</b><br/>upvalues: sub, rsub,<br/>this metatable"]
    classDef meta stroke:#9b59b6,stroke-width:3px
```

`__index` is a function because `v.x` needs `v`, which Lua doesn't pass on to the fallback of a table.

### Types and variants

Each has its own metatable. `Vec3.new` is found by Lua itself, without calling Rust:

```mermaid
flowchart LR
    vec3["<b>Vec3</b><br/>userdata with its index,<br/>in registry[&TYPES]"] -- "metatable" --> meta["<b>metatable of Vec3</b><br/>__index<br/>__name = 'Vec3'<br/>__metatable = false<br/>[&TYPES] = true"]:::meta
    meta -- "__index" --> members["<b>members</b><br/>new = function<br/>splat = function"]
    members -- "metatable" --> fallback["<b>metatable of members</b><br/>__index = lua_no_member<br/><i>raises: no member 'nwe'</i>"]:::meta
    classDef meta stroke:#9b59b6,stroke-width:3px
```

Variants (`Option.None`) are the same, and also have the operators, for `Option.None == value`. Functions shared by types get the type as their first argument (`BoundFunction`). Variants are passed by the script: `Option.Some:new{..}`.

### Functions and errors

```mermaid
flowchart LR
    f["<b>a Rust function</b><br/>lua_call_callable"] -- "upvalue" --> callable["userdata owning<br/>an Arc of the Callable"]
    callable -- "metatable" --> cmeta["<b>metatable of callables</b><br/>__gc = lua_drop_userdata"]:::meta
    e["<b>its error</b><br/>userdata owning<br/>an Arc of the FunctionError"] -- "metatable" --> emeta["<b>metatable of errors</b><br/>__tostring = its text<br/>__concat = its text .. other<br/>__gc = lua_drop_userdata<br/>__name = 'error'<br/>__metatable = false<br/>[&ERRORS] = true"]:::meta
    classDef meta stroke:#9b59b6,stroke-width:3px
```

Metatables of callables have no mark, as scripts never get their userdata.

### Operators

| Metamethod | Is | Why |
|------------|----|-----|
| `__unm`, `__len`, `__lt`, `__pairs`, `__tostring` | the type's `neg`, `len`, `lt`, `iter`, `display`, if it has them | the arguments fit already |
| `__add`, `__sub`, `__mul`, `__div`, `__mod`, `__pow` | `lua_operate`, always | calls `rsub(v, 2)` for `2 - v`, and names a missing function |
| `__eq` | `lua_call_equal`, one for all types | some versions only compare values whose `__eq` is the same |
| `__le` | `lua_less_or_equal` | `a <= b` is `not (b < a)` |

### The registry

Lua's registry is a table which scripts can't see. Besides the tables above, it has:

| Key | Value |
|-----|-------|
| `&CALLABLE_METATABLE`, `&ERRORS` | the metatables of callables and errors |
| `&EQUAL`, `&HANDLER` | `lua_call_equal`, and the message handler `lua_keep_traceback` |
| `&EMPTY` (5.1), `&ERROR_TEXT` (5.1 to 5.3) | see [versions](#versions) |
| a number from `luaL_ref` | a function kept by a `LuaFunction`. Removed when the VM is entered after that was dropped |
| `LUA_RIDX_GLOBALS` (since 5.2) | the global table of scripts |
| `&OWN_GLOBALS`, `&OWN_STRINGS` | Lua's own [environment](#environments): its global table, and its metatable of strings |

## Errors

```mermaid
flowchart LR
    fails["a Rust function<br/>fails"] --> raise["userdata raised, with the<br/>function's name and location"]
    raise --> caught{"in a pcall<br/>of the script?"}
    caught -- "yes" --> script["the script gets it,<br/>and can raise it again"]
    script -.-> caught
    caught -- "no" --> handler["<b>lua_keep_traceback</b><br/>runs before Lua unwinds,<br/>keeps the traceback"]
    handler --> pop["<b>lua_pop_error</b><br/>InteropError::Function"]
    pop --> attach["<b>attach_traceback</b><br/>when it leaves<br/>the outermost script"]
```

The traceback is kept per thread, as an error goes through several VMs if scripts call each other. The innermost one wins. Lua's own errors are strings, and go the same way as `InteropError::Message`.

## Environments

A VM has two environments. Scripts get one which only holds what `LuaGlobals` allows, Lua's own is kept for the code of `exec_unsandboxed`:

```mermaid
flowchart LR
    subgraph own ["Lua's own, in the registry"]
        direction TB
        owng["<b>globals</b><br/>everything: io, debug, .."] --> ownlib["<b>string</b>, table, .."]
        ownstr["<b>metatable of strings</b><br/>__index<br/>__metatable = false"]:::meta -- "__index" --> ownlib
    end
    subgraph script ["of scripts"]
        direction TB
        scriptg["<b>_G</b><br/>what LuaGlobals allows"] --> scriptlib["copies of<br/><b>string</b>, table, .."]
        scriptstr["<b>metatable of strings</b><br/>__index"]:::meta -- "__index" --> scriptlib
        scriptg --> wrap["<b>some are replaced</b><br/>load: only source code<br/>setmetatable: no __gc<br/>os: only SAFE_OS<br/>pairs: takes references"]
    end
    own -- "lua_install_globals<br/>copies tables" --> script
    bms["import_namespace<br/>export_namespace<br/>register_callback"] --> scriptg
    classDef meta stroke:#9b59b6,stroke-width:3px
```

`exec_unsandboxed` swaps them while it runs (`lua_swap_environment`):

| | while a script runs | while `exec_unsandboxed` runs |
|---|---|---|
| globals of code loaded by Rust | of scripts | Lua's own |
| `s:format()` | the `string` of scripts | Lua's own `string` |
| globals of code loaded by the `load` of scripts | of scripts | of scripts |

The rule behind this: **our code never calls anything a script can replace**. A script can assign to `string.format`, `_G` and `getmetatable("").__index`, and give `_G` a `__newindex` which runs while unsandboxed code writes to it. So:

- The environments share functions, which can't be changed, but no tables. `package` is the exception if you allow it, as `require` reads its paths from the original.
- Rust gets Lua's functions from upvalues (`lua_call_wrapped`) or the registry, never from globals, and sets globals raw.
- Functions of unsandboxed code which are given to scripts keep Lua's own globals, but run with the string methods of scripts.

`globals.rs` lists every allowed global: `DEFAULT`, `DEFAULT_OF_VERSION` and `SAFE_OS`. Libraries other than `os` are given as a whole, so look for new functions in them when updating a Lua version.

With `LuaGlobals::unrestricted`, for trusted scripts, there are still two environments, but scripts get a copy of everything, and only `setmetatable` and `pairs` are replaced.

## Limits

Both limits stop a script by letting an allocation fail, in the allocator in `vm.rs`. Only allocations of scripts do, never those of Rust functions.

For the time limit, a callback decides whether a script has run for too long:

```mermaid
flowchart LR
    hook["<b>lua_interrupt</b><br/>every 100 instructions,<br/>in Luau loops and calls"] --> stops{"<b>Interrupts::stops</b><br/>asks the callback"}
    alloc["<b>allocate</b><br/>every 256 KB"] --> stops
    stops -- "no" --> on["goes on"]
    stops -- "yes" --> fail["every allocation fails:<br/>Lua raises a memory error"]
    fail --> caught{"in a pcall<br/>of the script?"}
    caught -- "yes, the next<br/>instruction is interrupted" --> fail
    caught -- "no" --> pop["<b>lua_pop_error</b><br/>returns the error<br/>of the callback"]
```

- It is a memory error, as Lua calls the message handlers of `xpcall` for others, where nothing is interrupted.
- The allocator asks too, as each coroutine counts its own instructions from 5.1 to 5.4, and a single instruction can copy a lot of memory.
- LuaJIT calls no hooks from compiled code, so its JIT is turned off while there is a callback.
- C functions aren't interrupted. The default sandbox accepts that, it only protects memory safety. With the feature `strict_sandbox`, `stack/strict.rs` wraps every function a single call of which could take much longer than reading its arguments. For patterns, `match_steps` estimates the worst case from the length of the text and the repeated items. Check new functions for this too when updating a Lua version.

Nothing stops scripts from using memory through Rust functions, or from overflowing the native stack where Lua itself doesn't check it: deeply nested coroutines and `gsub` in LuaJIT, long patterns in 5.1 (without `strict_sandbox`), and nested `gsub` in 5.1 to 5.3 on stacks of 1 MB.

## Rules

A Lua error jumps to the closest `lua_pcall`. Rust functions in between are skipped without dropping anything, which leaks at best, and leaves pointers to freed memory at worst. So:

- Run the Rust code of functions called by Lua in `lua_run`, or in `outside_script` if it can't fail. Raise errors only when nothing is left to drop.
- Call `lua_check_finaliser_depth` first in such a function: any allocation can collect garbage, and so call a finaliser.
- Call `lua_reserve` before pushing. A function starts with 20 free slots.
- Use the `lua_State` a function was given, it can be the one of a coroutine.
- Read and write tables raw, metamethods are script code. A script called while Rust reads a table can change it, see `StackTable::for_each`.
- Only store values which are `Send` in a VM, and expect them to be dropped at any allocation.

## Versions

| What | Versions | So |
|------|----------|----|
| no `__pairs` | 5.1, LuaJIT, Luau | `pairs` is replaced |
| no `__gc` for userdata | Luau | userdata has a destructor instead |
| errors of finalisers reach the code which allocates | 5.1 to 5.3 | `lua_check_finaliser_depth` and `FINALISER_SLOTS` make sure they can be called |
| `lua_pcall` allocates the text of an error after it stopped catching them | 5.1 to 5.3 | the text is kept in the registry |
| garbage still counts after running out of memory | 5.1, LuaJIT, Luau | `run_script` collects it |
| the default collector lets references pile up | 5.4 | uses the generational one |
| `math.random` is seeded randomly | 5.4, Luau | seeded with 0 |
| no integers | 5.1, 5.2, LuaJIT, Luau | whole numbers are passed to Rust as integers |

## Testing

The tests of the crate run on every version, script tests on the one of the enabled feature:

```bash
cargo test -p bevy_mod_scripting_lua --features lua54 # lua53, lua52, lua51, luajit, luajit52, luau
cargo test --test script_tests --features lua54,rune
```

Debug builds check how Lua's C API is used, and abort if something is pushed without a free slot.
