# 03 Native implementations

Concept E of [the core design](2-luajit_core.md). A registered function can carry a hand-written Lua body; the
metatable picks the cheapest implementation that exists: native → C thunk → erased.

## Before and after
```rust
// before: one implementation, called through the Lua C API
registry.register("add", |a: Val<Vec3>, b: Val<Vec3>| Val::new(*a + *b));

// after: erased, plus an opt-in C thunk (world-free functions only, D5), plus a native body shipped next to the binding
#[script_bindings(thunk, native(luajit = "natives/vec3.lua"))]   // exact macro shape settled during implementation
impl Vec3 { fn add(a: Vec3, b: Vec3) -> Vec3 { a + b } }
```
```lua
-- natives/vec3.lua; the runtime prepends `local Vec3, sqrt = ...` and loads it with an empty env (no globals)
return {
  add    = function(a, b) return Vec3(a.x + b.x, a.y + b.y, a.z + b.z) end,   -- 3 adds, result sunk
  length = function(v) return sqrt(v.x * v.x + v.y * v.y + v.z * v.z) end,
}
```
```lua
local d = (a + b):length()
-- before: 2 C to Rust calls, a slot for a + b
-- D.2:    2 C calls (~4 ns), no allocation
-- E:      inlined: 3 adds, 3 multiplies, 2 adds, 1 sqrt; no call, no allocation
```

## Types
```rust
pub struct FunctionEntry {
    pub erased: DynamicScriptFunction,            // always present
    pub thunked: Option<CThunk>,                  // D: opt-in; every argument native, no world access
    pub native: HashMap<LanguageId, NativeImpl>,  // E
}

pub struct NativeImpl { pub source: Cow<'static, str> }
```

## Methods
```rust
impl FunctionBuilder {
    /// Used by the bindings macro. Rejected if any argument isn't a native type.
    pub fn native(self, language: LanguageId, body: NativeImpl) -> Self;
}

impl FunctionRegistry {
    /// Add or replace a body at runtime: how users override or extend the shipped ones.
    /// Bodies are trusted (they see the raw ctypes): Rust API only, never exposed to scripts.
    pub fn set_native(&mut self, type_id: TypeId, name: &str, language: LanguageId, body: NativeImpl);
}
```

## Lua side
```lua
-- once per type, when its metatable is built: possibly after scripts ran, so only prelude locals (raw_load, not `load`)
local function pick(entry)
  if entry.native then                                               -- inlined by the JIT
    return raw_load(PROLOGUE .. entry.native, "=native", "t", {})(Vec3, sqrt)
  end
  if entry.thunked then return c_thunk_wrapper(entry.thunked) end   -- one C call (D.2); args guarded (D4)
  return erased_call(entry.name)                                     -- one C to Rust call
end
mt.__add       = pick(ENTRIES.Vec3.add)
methods.length = pick(ENTRIES.Vec3.length)
```

## Which functions get a body
| function | implementation | why |
|---|---|---|
| `Vec3 + Vec3`, `Vec3 * f32`, `length`, `normalize` | native | a few float ops; the call would dominate |
| `Quat * Quat`, `Mat4 * Vec3` | C thunk (D.2) | more work per call; ~2 ns of call overhead is small next to it |
| anything taking `String`, `Vec`, or a non-native reference | erased | not native (B) |

Each body gets a script test against a known result. `+ - * /` and `sqrt` match f32 exactly; fused and
transcendental operations may not.
