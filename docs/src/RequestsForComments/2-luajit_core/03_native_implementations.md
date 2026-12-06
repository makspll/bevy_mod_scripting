# 03 Native implementations

Implementation reference for [D](2-luajit_core.md#d-c-thunks) and [E](2-luajit_core.md#e-native-implementations):
how a registered function's metatable entry is chosen, and how C thunk wrappers and native bodies are generated and
loaded. The main RFC explains why; this page lists every type and method, and the invariant each one upholds.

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
    pub signature: ThunkSignature,                // per argument: flattened leaves or by pointer, &mut or not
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
Generated per thunk from its `ThunkSignature`:
```lua
local SCRATCH = Vec3()                              -- one per wrapper; reachable only as an upvalue
local function scale(a, s)
  a = check(VEC3_CT, a)                             -- D4
  local st = C.bms_vec3_scale(a.x, a.y, a.z, s, SCRATCH)
  if st ~= C_DONE then raise(st) end                -- before anything is returned
  return Vec3(SCRATCH)
end
```
What the generator guarantees:
- every argument goes through `check(ct, a)`, which accepts a value of `ct` (`const` or not) or a reference whose
  `type_index` is `ct`'s, using `istype` alone (I4);
- a reference argument passed by address requires `current`, matching guards and `TYPED_READ`, or `TYPED_WRITE` for
  `&mut`; otherwise the call goes erased (I1, F1);
- at most one `&mut`; other reference arguments are copied to values first (I2);
- a `const` copy is refused as `&mut`;
- `&mut` arguments get their `changed_tick` written;
- a non-`C_DONE` status raises before the result is read.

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
