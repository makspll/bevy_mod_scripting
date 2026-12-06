# 03 Native implementations: per-language bodies for registered functions

Part of [the core design](2-luajit_core.md), concept E.

**Choice:** a registered function may carry a hand-written body in the script language. The binding picks the cheapest
implementation that exists (native → C thunk → erased). Native bodies come early (E1): on their own they remove the
call from hot maths.

## Today vs new
```rust
// today: one implementation per registered function
registry.register("add", |a: Val<Vec3>, b: Val<Vec3>| Val::new(*a + *b));   // stored as a DynamicScriptFunction
// new: the same entry, plus optional faster implementations
#[script_bindings(native(luajit = "natives/vec3.lua"))]   // E: bodies shipped with the bindings
impl Vec3 { fn add(a: Vec3, b: Vec3) -> Vec3 { a + b } }  // erased + C thunk (D) generated
```
```lua
-- natives/vec3.lua, next to the bindings
return { add = function(a, b) return Vec3(a.x + b.x, a.y + b.y, a.z + b.z) end }
```

## Types
```rust
pub struct FunctionEntry {
    pub erased: DynamicScriptFunction,            // always present
    pub thunked: Option<CThunk>,                  // D
    pub native: HashMap<LanguageId, NativeImpl>,  // E
}

pub struct NativeImpl { pub source: Cow<'static, str> }   // hand-written body
```

## Core methods
```rust
impl FunctionBuilder {
    /// Attach a native body for one language (used by the bindings macro). Rejected if any argument isn't native.
    pub fn native(self, language: LanguageId, body: NativeImpl) -> Self;
}

impl FunctionRegistry {
    /// Add or replace a native body at runtime: how users override or extend the shipped ones (E2).
    pub fn set_native(&mut self, type_id: TypeId, name: &str, language: LanguageId, body: NativeImpl);
}
```

## Language side
```lua
-- run once per type when its metatype is built
local function pick(entry)
  if entry.native then return load(entry.native)() end            -- E: inlined by the JIT
  if entry.thunked then return c_thunk_wrapper(entry.thunked) end -- D: one C call
  return erased_call(entry.name)                                   -- C to Rust call
end
mt.__add       = pick(ENTRIES.Vec3.add)
methods.length = pick(ENTRIES.Vec3.length)
```

## Testing
No drift check and no generated bodies (E3, E4). Each native body gets a script test against a known result, in the
existing suite. Basic float ops (`+ - * /`, `sqrt`) match f32 exactly; fused or transcendental ops may not, so tests
should cover them.

## Cases
| function | native body? | why |
|---|---|---|
| `Vec3 + Vec3`, `Vec3 * f32`, `length`, `normalize` | yes, hand-written | tiny and hot: the call would dominate |
| `Quat * Quat`, `Mat4 * Vec3` | C thunk (D.2) | more maths per call; the flattened thunk is close enough |
| anything taking `String`, `Vec`, references to non-native types | erased | not native (B) |

## Decisions
- **E1**: built early.
- **E2**: shipped bodies live in the bindings crates (macro plus `.lua` files); the registry can add or replace them.
- **E3**: no drift checks; script tests cover native bodies.
- **E4**: no generated bodies.
