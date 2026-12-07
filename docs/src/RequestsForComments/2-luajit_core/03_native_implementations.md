# 03 Native implementations

Implementation reference for [D](2-luajit_core.md#d-c-thunks) and [E](2-luajit_core.md#e-native-implementations):
how a registered function's metatable entry is chosen, and how C thunk wrappers and native bodies are generated and
loaded. The main RFC explains why; this page lists every type and method, and the invariant each one upholds.

## Before → after
Today every registered function is one erased path: a C to Rust call through `DynamicScriptFunction`, converting
each argument and the result through `ScriptValue`:
```lua
local w = a + b    -- __add → C to Rust call → ScriptValue → Vec3::add → ScriptValue → new userdata; the trace stops
```
After, each function picks the cheapest of three implementations once, when its type's metatable is built
(`pick`, below); the erased one stays as the fallback for everything else:
| implementation | call from Lua | when |
|---|---|---|
| native body (E) | none: plain Lua, inlined by the JIT | a few float ops, written by hand |
| C thunk (D) | one C call, ~2 ns, compiled into the trace | world-free functions over native types, opted in |
| erased | one C to Rust call, as today | everything else |
```lua
local w = a + b    -- native body: Vec3(a.x + b.x, a.y + b.y, a.z + b.z); 3 adds, the result sunk
```

## Declaring
```rust
#[script_bindings(thunk, native(luajit = "natives/vec3.lua"))]   // exact macro shape settled during implementation
impl Vec3 { fn add(a: Vec3, b: Vec3) -> Vec3 { a + b } }
```
- `thunk`: the macro rejects functions with a world parameter or a non-native argument or return type (D5).
- `native`: the file returns a table of bodies keyed by function name.
```lua
-- natives/vec3.lua; the runtime prepends `local Vec3, sqrt = ...` and loads it with an empty env (no globals)
return {
  add    = function(a, b) return Vec3(a.x + b.x, a.y + b.y, a.z + b.z) end,   -- 3 adds, result sunk
  length = function(v) return sqrt(v.x * v.x + v.y * v.y + v.z * v.z) end,
}
```

## Types
```rust
pub struct FunctionEntry {
    pub erased: DynamicScriptFunction,            // always present
    pub thunked: Option<CThunk>,                  // D: opt-in; every argument native, no world access
    pub native: HashMap<LanguageId, NativeImpl>,  // E
}

pub struct CThunk {
    pub symbol: *const c_void,                    // extern "C", catches panics, returns a status
    pub signature: ThunkSignature,                // per argument: flattened leaves or a scratch pointer, &mut or not
}

pub struct NativeImpl {
    pub source: Cow<'static, str>,
    pub needs: &'static [&'static str],           // ctypes and captured functions the prologue passes in
}
```

## Methods
```rust
impl FunctionBuilder {
    /// Used by the bindings macro. Rejected if any argument isn't a native type.
    pub fn native(self, language: LanguageId, body: NativeImpl) -> Self;
}

impl FunctionRegistry {
    /// Add or replace a body at runtime: how users override or extend the shipped ones.
    /// Bodies are trusted (they see the raw ctypes): Rust API only, never a reflected function (I3).
    pub fn set_native(&mut self, type_id: TypeId, name: &str, language: LanguageId, body: NativeImpl);
}
```

## Choosing an implementation
```lua
-- once per type, when its metatable is built: possibly after scripts ran, so only prelude locals (raw_load, not `load`)
local function pick(entry)
  if entry.native then                                               -- inlined by the JIT
    local chunk = raw_load(prologue(entry.native.needs) .. entry.native.source, "=native", "t", {})   -- text, empty env
    return guard_args(chunk(unpack(captured(entry.native.needs)))[entry.name], entry)   -- D4 guards
  end
  if entry.thunked then return c_thunk_wrapper(entry.thunked) end   -- one C call (D.2)
  return erased_call(entry.name)                                     -- one C to Rust call
end
mt.__add       = pick(ENTRIES.Vec3.add)
methods.length = pick(ENTRIES.Vec3.length)
```
Upholds I3: the chunk sees no globals, its names are upvalues, and it's loaded with the prelude's `raw_load`, so no
script function receives the ctypes passed to it.

## C thunk wrappers
Generated per thunk from its `ThunkSignature`. A thunk only ever sees Lua-owned memory (D6):
```lua
local SCRATCH_Q = Quat()                            -- one per wrapper; reachable only as an upvalue
local function rotate_x(r, angle)                   -- &mut self
  r = check_mut(QUAT_CT, r)                         -- a non-const value, or a reference to a Quat
  local st = C.bms_quat_rotate_x(r.x, r.y, r.z, r.w, angle, SCRATCH_Q)   -- reference fields: typed or erased loads
  if st ~= C_DONE then raise(st) end                -- before anything is read
  store_self(r, SCRATCH_Q)                          -- value: leaf stores; reference: __newindex's path
end
```
What the generator guarantees:
- every argument goes through `check(ct, a)` (`check_mut` for `&mut`, which also refuses `const` copies): a value of
  `ct` or a reference whose `type_index` is `ct`'s, tested with `istype` alone (D4, I4);
- `&` arguments are flattened scalars, or, past the C call's argument limit and for enum overlays, a pointer to a
  per-wrapper argument scratch filled by leaf loads;
- `&mut` arguments go through their own scratch and are written back with `store_self`, so every pointer a thunk
  gets is distinct and Lua-owned (I2);
- a reference argument is read through `value_of` and written through `store_self`, so `current`/`writable`, guards
  and the tick come from the same code as `__index`/`__newindex` (I1, F1);
- a non-`C_DONE` status raises before any result is read.
- leaf loads, flattening and stores are printed from the type's access plan, never written by hand
  ([L8](2-luajit_core.md#b1-scalar-only-ctypes)).

## Which functions get a body
| function | implementation | why |
|---|---|---|
| `Vec3 + Vec3`, `Vec3 * f32`, `length`, `normalize` | native | a few float ops; the call would dominate |
| `Quat * Quat`, `Mat4 * Vec3` | C thunk (D.2) | more work per call; ~2 ns of call overhead is small next to it |
| anything taking `String`, `Vec`, or a non-native reference | erased | not native (B) |
| world functions (`get_component`, `despawn`) | erased | never thunked (D5) |

## Tests
- Each body against a known result. `+ - * /` and `sqrt` match f32 exactly; fused and transcendental operations may
  not.
- Each wrapper with `nil`, a `Quat` for a `Vec3`, and a stale reference: an error or the erased path, never a C call
  with a bad argument.
- `getfenv` and `load` aren't reachable from scripts, and replacing a script's `load` doesn't affect a type imported
  afterwards.
