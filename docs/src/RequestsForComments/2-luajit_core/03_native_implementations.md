# 03 Native implementations: per-language bodies for registered functions

Part of [the core design](2-luajit_core.md), concept E.

**Choice:** a registered function may carry a body written in the script language. The binding picks the cheapest
implementation that exists (native → C thunk → erased), and a drift check keeps every native body equal to its Rust one.

## Today vs new
```rust
// today: one implementation per registered function
registry.register("add", |a: Val<Vec3>, b: Val<Vec3>| Val::new(*a + *b));   // stored as a DynamicScriptFunction
// new: the same entry, plus optional faster implementations
registry.register("add", |a: Vec3, b: Vec3| a + b)                    // erased + C thunk (D) generated
        .native(LUAJIT, NativeImpl::Generated(componentwise("+")));   // E: opt-in
```

## Types
```rust
pub struct FunctionEntry {
    pub erased: DynamicScriptFunction,            // always present
    pub thunked: Option<CThunk>,                  // D
    pub native: HashMap<LanguageId, NativeImpl>,  // E
}

pub enum NativeImpl {
    Source(&'static str),                         // hand-written: "function(a, b) return Vec3(a.x+b.x, a.y+b.y, a.z+b.z) end"
    Generated(fn(&TypeLayout) -> String),         // produced from the type's layout (B)
}

pub struct TypeLayout { pub c_name: &'static str, pub fields: Vec<FieldLayout> }   // from concept B
```

## Core methods
```rust
impl FunctionBuilder {
    /// Attach a native body for one language. Rejected if the signature isn't admitted by B.
    pub fn native(self, language: LanguageId, body: NativeImpl) -> Self;
}

/// Generator for ops that are per-field arithmetic on any-bit fields.
pub fn componentwise(op: &'static str) -> fn(&TypeLayout) -> String;
// componentwise("+") on Vec3 → "function(a, b) return Vec3(a.x + b.x, a.y + b.y, a.z + b.z) end"

impl FunctionRegistry {
    /// Every native body for a language: used by the binding and by the drift check.
    pub fn natives(&self, language: LanguageId) -> impl Iterator<Item = (TypeId, &str, &NativeImpl)>;
}
```

## Language side
```lua
-- run once per type when its metatype is built
local function pick(entry)
  if entry.native then return load(entry.native)() end          -- E: inlined by the JIT
  if entry.thunked then return c_thunk_wrapper(entry.thunked) end   -- D: one C call
  return erased_call(entry.name)                                 -- C to Rust call
end
mt.__add       = pick(ENTRIES.Vec3.add)
methods.length = pick(ENTRIES.Vec3.length)
```

## Drift check
```rust
#[test]
fn native_matches_rust() {
    for (type_id, name, native) in registry.natives(LUAJIT) {
        for args in arbitrary_inputs(type_id, 1000) {
            assert_eq!(call_native(native, &args), call_thunked(type_id, name, &args));   // bitwise for floats
        }
    }
}
```

## Cases
| function | native body? | why |
|---|---|---|
| `Vec3 + Vec3`, `Vec3 * f32` | generated (`componentwise`) | per-field arithmetic is the whole meaning |
| `Vec3::length`, `normalize` | hand-written, if E2 allows | `sqrt` matches f32; worth it in hot loops |
| `Quat * Quat`, `Mat4 * Vec3` | C thunk | not per-field; hand-writing invites drift |
| anything taking `String`, `Vec`, references | erased | not admitted by B |

## Open
- **E1**: part of the clean slate, or after A–D work.
- **E2**: where bodies live (per-type bindings, a file per language, user-provided).
- **E3**: drift check enforced at registration, or a CI convention.
- **E4**: generated component-wise ops count as native implementations, or hand-written only.
