# 07 The LuaJIT crate

Part of [RFC 2](2-luajit_core.md). How the design is laid out as code: a new crate, `bevy_mod_scripting_luajit`, next
to today's `bevy_mod_scripting_lua`, which stays as is. Written for readers who know BMS but not LuaJIT; the terms in
the glossary are enough to follow it.

## Glossary
| term | meaning |
|---|---|
| **FFI** (`ffi` library) | LuaJIT's built-in way for Lua to call C functions and read and write C memory directly |
| **ctype / cdata** | a C type declared to the FFI (`ffi.cdef`) / a value of one, owned by Lua's garbage collector |
| **metatable**, `__index`, `__newindex` | Lua's operator overloading: the functions that run for `r.x` and `r.x = v` |
| **upvalue** | a local variable captured by a closure; the only place the runtime keeps privileged values |
| **prelude** | the crate's Lua runtime (`lua/prelude.lua`): runs once per state, before any script, with full FFI access |
| **trace** | a loop LuaJIT compiled to machine code. A call through the Lua C API (mlua's callbacks) ends it |
| **`ffi.gc` finaliser** | a destructor Lua's GC runs on a cdata, at any allocation |

## Where things live
Most of the design isn't LuaJIT-specific and lands in the shared crates; the new crate holds only what touches Lua:

| piece | crate | RFC |
|---|---|---|
| `Copy` `ReflectReference`, `PathRef`, `StrongRef`, allocator and release queue | `bevy_mod_scripting_bindings` | A, A.4 |
| `WorldAccessGuard`, `GuardCache`, `structural_change` | `bevy_mod_scripting_world` | §0 |
| `flat_fields`, access plans (`Op`, `AccessPlan`) | `bevy_mod_scripting_ffi` | B.1, L8 |
| `#[script_bindings(thunk, native(..))]` | `bevy_mod_scripting_derive` | D, E |
| everything below | `bevy_mod_scripting_luajit` | |

```
bevy_mod_scripting_luajit/
  Cargo.toml        mlua = { features = ["luajit", "vendored", "send"] }; luajit-src pinned
  lua/prelude.lua   ctypes, metatables, query step functions, the script environment; returns the runtime table
  src/
    lib.rs          LuaJitScriptingPlugin, LuaJitContext, the callback handler, load and reload
    boundary.rs     creating the state, running the prelude, set_globals to the allowlisted env (SF3)
    state.rs        State: everything Lua points into (epoch, THIS_RUN, guards, batches, queries, release queue)
    entry.rs        EntryFrame: every Rust → Lua call goes through it (§0)
    reference.rs    read_cdata (SF1), copy-out and write-back, push_ref, resolve/refresh, erased get/set (A)
    types.rs        native types: type_index table, ctype declarations and access plans printed as Lua (B)
    query.rs        compile (claims, filter check), the batch fill, Batch/TermSlot (C)
    ffi.rs          every extern "C" fn Lua calls, and the table of their addresses handed to the prelude
    natives.rs      loading native bodies with raw_load (E)
```

## The state
Lua holds raw pointers into it (the epoch, the batches, the release queue), so it's boxed once and never moves. It
plays the role of today's `LuaContext` app data:
```rust
pub struct LuaJitContext {
    lua: Lua,
    state: Box<State>,          // pointers into it are upvalues of the prelude
    guard_cache: GuardCache,    // G1: the exclusive guard and its RegistryCache, rebound per entry
}
struct State {
    epoch: Arc<AtomicU64>,                 // read by Lua on every typed access (`EPOCH[0]`)
    this_run: Arc<AtomicU32>,              // stamped into change ticks by typed stores
    guards: Vec<WorldGuard<'static>>,      // one per open EntryFrame, innermost last
    dirty: bool,                           // a structural change happened in this entry
    batches: Vec<Box<BatchBuffer>>,        // owned by the entries that filled them
    queries: Vec<CompiledQuery>,
    releases: Arc<ReleaseQueue>,           // finalisers get this address, never the state's (finding 100)
    push_ref: Function,                    // prelude closure: Rust can't create cdata itself
}
```

## Startup (boundary.rs)
```rust
let lua = unsafe { Lua::unsafe_new_with(StdLib::ALL_SAFE | StdLib::FFI, LuaOptions::new()) };
let runtime: Table = lua.load(PRELUDE).call((
    state_ptr, epoch_ptr, this_run_ptr,   // light userdata; the prelude casts them to typed pointers
    ffi::table(&lua)?,                    // name → address of each extern "C" fn (no exported symbols needed)
    rust_calls(&lua)?,                    // the C to Rust calls: resolve, refresh, erased_get/set, compile
    types::describe(&lua, &registry)?,    // type indices, ctype declarations, printed access plans
))?;
state.push_ref = runtime.get("push_ref")?;   // kept in Rust, never a global
lua.set_globals(runtime.get::<Table>("env")?)?;   // scripts only ever see this table
```
The prelude turns each address into a typed function pointer once, as an upvalue:
```lua
local query_next = cast("Batch*(*)(void*, uint32_t, Batch*)", FFI_FNS.query_next)
local EPOCH      = cast("const uint64_t*", EPOCH_LUD)
```
After `set_globals`, context initializers and `register_plugin_globals` run as today, against the script env.

## Flows
**A callback** (`lib.rs`, `entry.rs`): the handler is today's `lua_handler` inside an entry.
```rust
pub fn luajit_handler(args: Vec<ScriptValue>, .., ctx: &mut LuaJitContext, world: WorldGuard) -> Result<ScriptValue, InteropError> {
    let handler: Function = ctx.lua.globals().raw_get(label.as_ref())?;
    EntryFrame::enter(&mut ctx.state, world, |lua| {          // fresh epoch; on exit: restore or bump, and
        let args = args.into_iter().map(|a| into_lua(lua, a)); // the outermost frame frees batches, drains releases
        handler.call::<Value>(args.collect())
    })
}
```
Every other Rust → Lua call (a held Lua function called from a binding, `script_value.rs`) goes through
`EntryFrame::enter` too (§0, finding 76).

**`t.translation.x = 5`** (prelude only): `__newindex` reads the reference's words, checks `writable` against
`EPOCH[0]`, stores the `f32` and the tick. No Rust runs. If the cache is stale, it makes one C to Rust call:
```
prelude __newindex ─stale─▶ rust_calls.refresh ─▶ reference.rs: read_cdata (ctype id check), claim (write first),
                                                   resolve, release, write the cache back ─▶ typed store
                     ─not native─▶ rust_calls.erased_set ─▶ today's ReflectReference::set through dispatch
```

**`query(Transform, Velocity)`**: `compile` (a C to Rust call, `query.rs`) claims each term and checks the filter,
then the step function calls `query_next` (a C call, `ffi.rs`) once per archetype to fill a `Batch`. Rows become
references in Lua.

**Values crossing** (`reference.rs`): `into_lua` pushes a `ScriptValue::Reference` through `push_ref`, moving the
`StrongRef`'s count into the cdata; `from_lua` reads a cdata with `read_cdata`, which checks its ctype id against the
state's table before reading a byte. Native values (`Vec3`) cross as cdata by value.

**A GC'd owned reference**: its `ffi.gc` finaliser calls `ffi::release_owned(queue_addr, id_bits)`, which only pushes
onto the queue; the outermost `EntryFrame` drains it.

## Rules for `ffi.rs`
Every `extern "C"` function Lua can reach:
```rust
unsafe extern "C" fn bms_vec3_scale(x: f32, y: f32, z: f32, s: f32, out: *mut Vec3) -> i32 {
    status(|| { unsafe { out.write(Vec3::new(x, y, z) * s) }; C_DONE })   // catch_unwind → C_PANIC; never unwinds
}
```
- returns a status, which the Lua wrapper checks before reading `out` (D.2);
- never touches Lua and never runs script code: no `lua_State` argument, no mlua call;
- thunks touch no world (D5); only `query_next` and `release_owned` touch the state, through the pointer they're given.

## Per stage
| stage ([plan](2-luajit_core.md#staged-plan)) | modules |
|---|---|
| 0. Script boundary | `boundary.rs`, `lib.rs` (plugin, handler without caching), prelude's env |
| 1. Entries | `entry.rs`, `state.rs` (epoch, guards) |
| 2. Native values | `types.rs`, `natives.rs`, `reference.rs` (`read_cdata` only), prelude's ctypes and constructors |
| 4. Cached references | `reference.rs`, prelude's metatables |
| 5. Batched iteration | `query.rs`, `ffi.rs` (`query_next`), prelude's step functions |
| 6. C thunks | `ffi.rs` (generated thunks), prelude's wrappers |

Stage 3 (`Copy` references, allocator) lands in `bevy_mod_scripting_bindings` and only changes `reference.rs`'s
conversions.
