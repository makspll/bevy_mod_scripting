# 05 Access plans

Implementation reference for [B.1](2-luajit_core.md#b1-scalar-only-ctypes) (L3, L5, L8): how a native type's Rust
layout becomes the Lua code that reads and writes it. The main RFC explains why; this page shows the key steps.

## Before
The ffi crate already describes each overlay as a C declaration (`FfiField::C_DECL`), mirroring the Rust layout:
```c
typedef struct { float x, y, z; } Vec3;
typedef struct { Vec3 translation; Quat rotation; Vec3 scale; } Transform;
typedef struct { uint8_t tag; union { struct { float _0; } A; struct { uint8_t _0; } B; }; } Shape;
```
Handing that to scripts as is breaks I3 and I4 ([B.1](2-luajit_core.md#b1-scalar-only-ctypes)): `t.translation` is a
`Vec3 &` into its parent, arrays allow pointer arithmetic, and the union reads the same tag bytes through different
types, which LuaJIT's load forwarding gets wrong (verified). Today none of this matters, because scripts only reach
values through reflection.

## After
Three steps, each in one place:

**1. Flatten (ffi crate, L3).** `flat_fields` lists the scalar leaves:
```rust
// Transform
FlatField { path: "translation.x", offset: 0,  c_type: F32, read_only: false, guards: &[] }
FlatField { path: "rotation.w",    offset: 24, c_type: F32, read_only: false, guards: &[] }
// Shape
FlatField { path: "A.0", offset: 4, c_type: F32, read_only: false, guards: &[Guard { offset: 0, variant: A }] }
FlatField { path: "B.0", offset: 4, c_type: U8,  read_only: false, guards: &[Guard { offset: 0, variant: B }] }
```

**2. Plan (core, L8).** Core turns the leaves into ops. This is where the rules L5 relies on live, and where a Rust
check proves them for every registered type: each tag offset has one `Scalar`, and each variant plan stores every
leaf, then the tag.
```rust
pub enum Op { Guard { offset: usize, ty: Scalar, expect: u64 }, Load { offset: usize, ty: Scalar }, Store { offset: usize, ty: Scalar } }
pub struct AccessPlan { pub read: Vec<Op>, pub store: Vec<VariantPlan> }
pub struct VariantPlan { pub leaves: Vec<Op>, pub tag: Option<Op> }

fn plan(fields: &[FlatField]) -> AccessPlan;   // pure: no world, no Lua
```

**3. Print (prelude, plain Lua).** At startup the prelude receives each plan as a Lua table and prints it into
source, loaded once with `raw_load` (no script can reach the result's upvalues, I3). Each op arrives as
`{ offset, ty, leaf }`, each variant as `{ expect, leaves }`, and a tagged plan carries `tag = { offset, ty }`:
```lua
local PTR = { f32 = "F32P", u8 = "U8P", u32 = "U32P" }   -- scalar → pointer ctype upvalue

local function print_store(name, plan)
  local out = { ("return function(at, x)\n  x = check(%s, x)\n"):format(plan.ct) }
  for i, variant in ipairs(plan.store) do
    if plan.tag then out[#out + 1] = ("  %s x.__tag == %d then\n"):format(i == 1 and "if" or "elseif", variant.expect) end
    for _, op in ipairs(variant.leaves) do
      out[#out + 1] = ("    cast(%s, at + %d)[0] = x.%s\n"):format(PTR[op.ty], op.offset, op.leaf)
    end
  end
  if plan.tag then
    out[#out + 1] = ("  end\n  cast(%s, at + %d)[0] = x.__tag\n"):format(PTR[plan.tag.ty], plan.tag.offset)   -- last
  end
  out[#out + 1] = "end"
  return table.concat(out)
end
```
Printed for the two types above:
```lua
return function(at, x)                      -- FIELDS[TRANSFORM].translation.store
  x = check(VEC3_CT, x)
    cast(F32P, at + 0)[0] = x.x
    cast(F32P, at + 4)[0] = x.y
    cast(F32P, at + 8)[0] = x.z
end
return function(at, x)                      -- FIELDS[TARGET].shape.store
  x = check(SHAPE_CT, x)
  if x.__tag == 0 then
    cast(F32P, at + 4)[0] = x.A_0
  elseif x.__tag == 1 then
    cast(U8P, at + 4)[0] = x.B_0
  end
  cast(U8P, at + 0)[0] = x.__tag             -- the tag's one scalar type, written last
end
```
Every other piece of generated Lua is printed from the same plans: guarded reads (`check_guards`), `value_of`,
`store_self`, thunk argument flattening (D.1), constructors and `__eq`. A rule changes in one Rust function, and the
check runs against every type.

| concern | before | after |
|---|---|---|
| layout | nested C structs and unions | scalar leaves (L3) |
| field access | reflection, a C to Rust call | printed loads and stores, compiled into the trace |
| tag rules (one type per tag, tag last) | n/a (reflection) | stated once in `plan`, checked in Rust (L5, L8) |
| Lua code generation | n/a | plain Lua printer over plan tables |
