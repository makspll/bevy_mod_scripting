# LuaJIT Core Design

Status: draft, open for comments.

The goal: native-speed ECS access from LuaJIT in BMS. Rust owns the data and lays out memory; Lua runs the per-item logic.
This covers LuaJIT only; other languages come later, but concept A changes BMS-wide types and benefits every language.

| Concept | One line |
|---|---|
| **A. References** | `ReflectReference` becomes small, `Copy` plain data with its address cached inline; LuaJIT holds it as cdata |
| **B. Layouts** | which types Lua may read and write as raw memory, and how |
| **C. Batched iteration** | Rust lays out many references at once, Lua walks them |
| **D. C thunks** | calling Rust functions with C calls to C thunks, instead of C to Rust calls |
| **E. Native implementations** | hand-written per-language bodies for registered functions; no crossing at all |

What scripts get out of it: [Use cases](#use-cases). Code sketches per design choice: [01 Allocator](01_allocator.md),
[02 ReflectReference](02_reflect_reference.md), [03 Native implementations](03_native_implementations.md).

---

## 0. Foundation

### JIT rule
Hot paths stay inside a trace:
- Metamethods are **Lua functions** that do only FFI loads and stores, C calls, or plain Lua calls.
- No C to Rust calls in metamethods, no vararg functions, no recursion over varargs on hot paths.
- C thunks never touch the `lua_State` and never run script code. They can only return C data, never userdata.
- Cold paths (the erased tier) are C to Rust calls, which break the trace only where they're used.

### Terms: three kinds of crossing
| term | what it is | example | cost |
|---|---|---|---|
| **C to Rust call** | Lua calls a `lua_CFunction` through the Lua C API; arguments and results are converted via `ScriptValue` | the erased tier | ~0.3–2 µs; the trace stops (stitches) |
| **C call** | LuaJIT calls an `extern "C"` function pointer directly through the FFI; arguments are raw memory | a C thunk, `next_table` | ~10–50 ns; compiled into the trace |
| **no call** | an FFI load or store | `t.translation.x` with a current cache | a load |

A **C thunk** is the `extern "C"` shim generated per registered function that a C call goes to (concept D).

### Soundness invariants
| # | Invariant | Enforced by |
|---|---|---|
| I1 | A cached address is used only while its epochs are current | an epoch check before every load or store |
| I2 | No Rust reference is alive while Lua runs | claim, read the address, release; only addresses escape |
| I3 | Scripts never hold raw pointer cdata | addresses kept as integers inside references, batches kept in upvalues |
| I4 | No Rust typed read ever sees an invalid bit pattern | type admission (B) and checked writes |
| I5 | A reference to a freed allocation is an error, never UB | generational allocation ids (A.4) |

**Epochs:**
- `structural`: global, bumped by every structural change a script can reach, only under exclusive access. Everything that
  changes structure must go through a global write claim. `as_unsafe_world_cell` is the escape hatch, so CI runs a paranoid
  mode that re-resolves every cached address as a safety net.
- `context`: bumped every time Rust enters script code. It starts at 0, and nothing is cached while it is 0, so code run
  outside script entry can't keep addresses across frames. It's per Lua state today; a BMS-wide cache makes it a property
  of script entry for every language.

---

## A. References

### A.1 How references work today
A reference is an identity plus a path. It never holds the value or its address:
```rust
struct ReflectReference { base: ReflectBaseType /* type_id + base_id */, reflect_path: ParsedPath /* Vec */ }
enum ReflectBase { Component(Entity, ComponentId), Resource(ComponentId), Owned(ReflectAllocationId /* Arc */), Asset(UntypedHandle, ComponentId) }
```
Every operation takes the same five steps, whatever the base:
```
claim access → base to a pointer → walk the path → operate on a dyn PartialReflect → release
```
- **Base to a pointer** is the only step that depends on the base: world storage, the allocator's `Arc`, or `Assets<T>`.
- **get** (`default_get`): `push_path`, then `into_script_erased`. Primitives come back as values, anything else as a deeper
  reference.
- **set** (`default_set`): `from_script_erased(target_type, value)` builds a `Box<dyn PartialReflect>` (a reference on the
  right-hand side is cloned out), then `try_apply`.

That's why `get_component(e, T).x = new(V).x` works: both sides are `(base, path)`, and only "base to a pointer" knows one
lives in the world and the other in the allocator.

### A.2 The new `ReflectReference`
It becomes small, `Copy`, plain data, with the resolution cached inline:
```rust
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ReflectReference {
    pub cache: AddressCache,     // first, at fixed offsets: the only part Lua reads. Ignored by Eq and Hash
    pub base: ReflectBase,       // plain ids, opaque bytes to Lua
    pub type_index: u32,         // interned TypeId of the value at the end of the path
    pub flags: u32,              // READ_ONLY: set when the access that resolved it was read-only (D2)
    pub path: PathRef,           // static or dynamic path (A.3)
}
#[repr(C)] #[derive(Clone, Copy)]
pub struct AddressCache { address: usize /* 0 = none */, changed_tick: usize, structural: u64, context: u64 }

#[derive(Clone, Copy)]
pub enum ReflectBase {
    Component(Entity, ComponentId),
    Resource(ComponentId),
    Owned(AllocationId),                  // was Arc: now { index, generation } (A.4)
    Asset(UntypedAssetId, ComponentId),   // was UntypedHandle: weak; a StrongRef keeps the asset alive (R3)
}

#[derive(Clone, Copy)]
pub enum PathRef {
    Static(PathId),          // struct-shaped paths: interned forever, bounded by the shapes of types
    Dynamic(AllocationId),   // a path with a runtime key (list[i], map["k"]): a ParsedPath in a counted slot (R2)
}
```
- In LuaJIT it is **cdata of the same bytes**. The cdef declares the cache fields and the total size and alignment; the
  identity is an opaque `uint8_t[N]`, with sizes and offsets checked against Rust at startup.
- One generic ctype for every reference; its metamethods dispatch on `type_index` (R5).
- Rust reads a reference from a cdata with no decoding: `*(lua_topointer(l, idx) as *const ReflectReference)`.
- A C call can return one (it's plain data), and the JIT can sink it in a loop.
- Bytewise copies are correct, because the Rust type is `Copy` too.

**What caching changes:** exactly one step. "Base to a pointer, then walk the path" becomes a stored address while the
epochs are current. The identity, the claims and the get/set semantics are unchanged.

### A.3 Stable and unstable path steps
An address can only be cached through steps whose offset depends on the type alone:

| step | stable? | why |
|---|---|---|
| struct field, tuple field, fixed array element | yes | fixed offset per type within one binary |
| `Vec`/`VecDeque` index, map key | no | the buffer reallocates |
| `Option`/enum payload, the enum has an overlay | guarded | the cache stops at the enum; each payload access first compares the tag (a load and a compare) |
| `Option`/enum payload, no overlay | no | the variant can change without any epoch moving (`Some` → `None`) |
| `Box`, `Arc`, or any other indirection | no | the pointee can be replaced |

- The cache holds the address at the end of the **stable prefix**. The **unstable suffix** is walked through reflection
  from there on every access, so references into `Option` payloads stay correct by construction.
- `push_path` derives a child's cache from its parent: a stable step gives `address + offset`; an unstable step clears it.
- Struct-shaped paths intern to a bounded set (`PathRef::Static`). A path with a runtime key (`list[i]`, `map["k"]`)
  lives in a counted allocator slot (`PathRef::Dynamic`), held like an owned value (A.4) and freed when the last
  reference to it dies. Interning those forever would leak (~150 B per distinct path, unbounded for growing `Vec`s or
  generated keys); the count only costs on erased paths, which already pay a C to Rust call (R2).
- Native types (B) never have dynamic steps: they hold no `Vec` or map, and fixed arrays are `base + i * size`.

### A.4 Ownership
`ReflectReference` is `Copy`, so it can't own anything. Ownership moves to three places:

**Allocator slots: generation and strong count.**
```rust
#[repr(C)] #[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct AllocationId { index: u32, generation: u32 }
struct Slot { generation: u32, strong: u32, born: u64, claims: SharedClaims, value: Option<Box<dyn PartialReflect>> }
// retain(id), release(id): strong == 0 → drop the value, generation += 1
// get(id): a stale generation is an InteropError (I5)
```

**`ScriptValue` holds a strong reference.** Everything that keeps a value beyond one call stores a `ScriptValue`:
callback messages and their responses, `DynamicComponent.data`, `ScriptEvent.payload`, curried receivers, user resources.
```rust
pub enum ScriptValue { .., Reference(StrongRef), .. }
pub struct StrongRef(ReflectReference);   // Clone retains, Drop releases: the Owned base, a Dynamic path slot, an asset handle
impl StrongRef { pub fn get(&self) -> ReflectReference { self.0 } }   // a Copy, valid for this call
```

**Language objects hold one count each.** Every Lua cdata whose base is `Owned` or whose path is `Dynamic`, *including
references derived from it*, retains when pushed and releases in its finalizer (R7):
```lua
local v = Thing.new()       -- Rust allocates (strong 0, floating); the push retains → 1; ffi.gc(v, release)
local w = v.inner           -- a derived reference, same AllocationId: retain → 2, ffi.gc(w, release)
v = nil; collectgarbage()   -- → 1: w keeps the allocation alive, so it can't dangle
```
Component and resource references carry no finalizer: they're plain, and the world owns their values. Only owned
values of non-native types and dynamic paths pay for counts, and both are on the erased path already; native values are
by-value cdata (R1) and never counted. A derived reference never fails because the GC collected its root.

**Assets are weak, with a strong upgrade (R3).** `ReflectBase::Asset` holds an `UntypedAssetId`, so an unloaded asset
is an access error. A `StrongRef` to an asset retains a strong `UntypedHandle` in a counted handle table, so storing the
reference in a `ScriptValue` keeps the asset loaded.

**Floating allocations are swept.** A Rust function that allocates (`construct`, a non-primitive return value) produces
`strong == 0`. If it never reaches a language object or a `ScriptValue`, the sweep frees it at the end of each callback (R4). This is
the autorelease-pool pattern, and Rust functions don't change.

**Plain types aren't allocations.** For types admitted by B (`Vec3`, `Quat`, `Transform`), `Vec3.new` returns a by-value
cdata owned by the Lua GC: no slot, no count, no finalizer, and it can be sunk. When Rust needs a reference to one:
- a C thunk (D) gets its address for the duration of the call;
- an erased call copies it into a floating allocation (written back for `&mut`), which is then swept.

Every plain value in Lua is the same by-value cdata, whichever path made it (R1). An erased function returning a plain
type can't create cdata through the Lua C API, so its generated wrapper creates an **output slot** and Rust fills it:
```lua
local function spawn_point(name)       -- spawn_point(name: String) -> Vec3: erased
  local out = Vec3()                   -- Lua creates the cdata
  rust_fn(out, name)                   -- C to Rust call; Rust writes through lua_topointer(l, 1)
  return out
end
```
- One slot per plain aggregate in the return; numbers, strings and references are pushed as usual.
- `rust_fn` lives only in the wrapper's upvalue: a script passing a string would make Rust write into it.
- Results are written last, just before returning. Return types known only at runtime use a per-state `RET` buffer
  and `ffi.copy`.
- A startup self-check reads a known `Vec3` through `lua_topointer` (LuaJIT 2.0 returned the header instead).

### A.5 Tiers and their currency
| Tier | Currency | Ownership | Used for |
|---|---|---|---|
| typed (LuaJIT, FFI) | `ReflectReference` (`Copy`, cached address) and by-value cdata | weak; Lua objects hold counts | field loads and stores, C thunks, query rows |
| erased (Rust dispatch) | `ScriptValue` | strong (`StrongRef`), `Clone` | non-plain types, functions without a C thunk, stale caches |
| storage across calls | `ScriptValue` | strong | messages, script components, curried receivers, user resources |

`ScriptValue` stays the flexible slow path: anything the typed tier can't express falls back to it. Converting between
the tiers:
```rust
ScriptValue::Reference(StrongRef::from(reference))          // typed → erased: retains for Owned bases
let reference = value.as_reference()?.get();                // erased → typed: valid for this call
```

Accessing a field picks the tier per field, on the same reference:
```lua
mt.__index = function(r, k)
  local field = FIELDS[r.type_index][k]     -- { offset, ctype } for fields admitted by B, else nil
  if field ~= nil and r.cache.address ~= 0
     and r.cache.structural == STRUCTURAL[0] and r.cache.context == CONTEXT[0] then
    return load(r, field)                   -- typed tier: compiled to a load
  end
  return erased_get(r, k)                   -- erased tier: a plain call into Rust
end
```
```rust
fn erased_get(r: &mut ReflectReference, key: ScriptValue) -> Result<ScriptValue, InteropError> {
    // claims as today; starts from r.cache.address when current (skipping the world lookup),
    // else resolves fully and refreshes r.cache in place; then walks the unstable suffix and runs into_script_erased
}
```
A stale reference never fails: it falls back to a full resolve and comes back with a fresh cache. Caches are filled
lazily, on first access (R6); crossings that resolve anyway (C thunks, query rows, callback arguments) arrive filled.

### A.6 Crossings
Every reference reaches Lua in one of four ways, plus the way back. All of them meet at one point: pushing a reference into
Lua, which is where the cache gets attached.

**1. Function return value**
```lua
local t = world.get_component(e, Transform)
```
- Today: the registry function builds the identity only, then it's pushed as a userdata.
- New, as an erased call: pushed with an empty cache, filled on first access (R6).
- New, as a C thunk (D): a C call that resolves and writes a ready `ReflectReference` with a filled cache.

**2. Namespace global**
```lua
local time = bms.time      -- a NamespaceValue maker: |world| Ok(ScriptValue::Reference(..))
```
- The maker runs on import, and the value is pushed as in 1. Globals live across callbacks, so `context` makes the cache
  stale on every callback: one re-resolve per callback, then hits.
- `bms.world` is a `ScriptValue::Type`, not a reference, and isn't involved.

**3. Walking an existing reference**
```lua
local p = t.translation    -- stable step: cache = parent + offset, no Rust call
p.x = 5                    -- typed store + change tick
local c = list[3]          -- unstable step: a reference with an empty cache, through the erased tier
```

**4. Callback arguments**
```lua
function on_update(time, rows) end   -- script system params (Res, EntityQuery), events, observers
```
- Rust has just resolved these (it matched the query and claimed the resource), so it pushes them **pre-filled**.

**Lua → Rust**
```lua
world.insert_component(e, Transform, t)   -- t: a ReflectReference cdata
t.rotation = other.rotation
```
- `FromScript` reads the `ReflectReference` out of the cdata; its cache comes along. Rust functions don't change; they just
  resolve faster when the cache is current.

| crossing | where it's made | cache on arrival |
|---|---|---|
| 1. function return | registry function or C thunk | empty (erased call) or filled (C thunk) |
| 2. namespace global | `NamespaceValue` maker | empty, and stale again every callback |
| 3. walking | `push_path` from the parent | parent + offset, or empty |
| 4. callback arguments | script system params, events | pre-filled |
| Lua → Rust | `FromScript` | whatever Lua holds |

### A.7 Write-through (D2)
One rule for every read:

> **Reading through a reference gives a reference. Reading through a value gives a value. Leaf scalars are numbers.**
> Values come only from constructors, arithmetic and explicit copies.

```lua
local t = world.get_component(e, Transform)
t.translation.x = 5                -- t.translation: a reference (parent + offset, sunk); .x = 5: a typed store + tick
local p = t.translation; p.y = 1   -- writes the component: hoisting a reference is safe
local v = t.translation * 2        -- arithmetic: a value (by-value cdata)
local c = t.translation:copy()     -- an explicit value
other.translation = t.translation  -- assignment copies the bytes
```
The store, step by step:
```lua
mt.__newindex = function(r, k, v)
  local field = FIELDS[r.type_index][k]
  if field == nil or bit.band(r.flags, READ_ONLY) ~= 0 or not current(r.cache) then
    return erased_set(r, k, v)                       -- C to Rust call: claims, checks, refreshes the cache
  end
  ffi.cast(field.ptr, r.cache.address + field.offset)[0] = v    -- const fields (C_READ_ONLY) are rejected by LuaJIT
  ffi.cast(TICK_PTR, r.cache.changed_tick)[0] = THIS_RUN[0]      -- Changed<T>
end
```
Safety:
- **Stale addresses (I1):** the epochs are checked before every load and store; a stale cache refreshes through Rust.
- **Claims:** a cache is only filled by a resolve that took the claim, as today, and only lives until `context` moves.
  Rust re-entering script code bumps `context`, so a reference can't keep an address across a Rust holder's borrow:
  the next access re-resolves and re-claims, and fails if the access conflicts.
- **Aliasing (I2):** no Rust reference is alive while Lua runs; C calls and C to Rust calls that borrow the same value
  run while Lua is suspended.
- **Read-only access:** references from read-only access (`query(&T)`, a read-only resource) carry `READ_ONLY`; every
  write goes to the erased path, which rejects it.
- **Valid bytes (I4):** typed stores only go through field types; fields whose writes could break validity or invariants
  are `const` in C (`FfiField::C_READ_ONLY`, B).
- **Change ticks:** every typed store writes `changed_tick`; the column summary tick is still the open item.

`get_component(e, T).x = new(V).x`, for different field types of `x`:

| type of `x` | reading the right-hand side | writing the left-hand side |
|---|---|---|
| `f32` | typed load → a Lua number | typed store + change tick |
| `Vec3` (native) | a reference (parent + offset) | typed store (bytes copied) + change tick |
| `String` (not native) | erased tier → `ScriptValue::Reference` | erased tier: `from_script_erased` clones it, then `try_apply` |
| `Vec3`, left-hand side stale | a reference | refresh through Rust, then the typed store |

The base kinds never meet: each side resolves its own base, and values cross as Lua numbers, by-value cdata or
`ScriptValue`s.

### A.8 Decisions for references
- **R1:** plain types are by-value cdata, one representation, with output slots for erased returns (A.4).
- **R2:** static paths are interned; dynamic paths live in counted allocator slots (A.3).
- **R3:** asset references are weak; a `StrongRef` keeps a strong handle (A.4).
- **R4:** floating allocations are swept at the end of each callback.
- **R5:** one generic `ReflectReference` ctype; metamethods dispatch on `type_index`, read-only is a flag.
- **R6:** caches are filled lazily, on first access.
- **R7:** derived references from owned values take a count each; only owned non-native values and dynamic paths pay.
- **D2:** write-through (A.7).
- **Deferred, R8:** carry plain arguments of erased calls as bytes in a `ScriptValue::Plain` variant instead of floating
  allocations, once a microbench (`insert_component` with a plain value) shows the slot matters.
- **Deferred, R9:** with R8, read the ctype id from LuaJIT's `GCcdata` header, or tag plain arguments in the Lua wrapper.

---

## B. Layouts

Only **explicitly registered native types** get a C layout (L2). Their overlays come from the ffi crate
(`unsafe_c_overlay!`, `FfiField`): `#[repr(C)]` mirrors checked against the Rust layout at compile time. There are no
measured offsets. A native type:
- is `Copy` with no `Drop`;
- has no pointer fields: C may copy a pointer Rust gave it, but never make one from an integer;
- describes what C may do with it through `FfiField`'s constants.

Construction and writes follow from those constants, with no extra marker trait (L1):

| `FfiField` says | C-side writes | construction from scripts |
|---|---|---|
| `NICHE_FREE`, not `C_READ_ONLY` (`f32`, `Vec3`, `Quat` fields) | free | the raw ctype constructor: `Vec3(1, 2, 3)`, sunk by the JIT |
| `C_READ_ONLY` (`NonZero*`, `#[read_only]` overlays such as `Dir3`) | none: fields are `const`, LuaJIT rejects stores | Rust constructors only: a C thunk, or a native constructor that validates |
| has niches (`Entity`, `bool`, `char`) | only through the field's own type | Rust constructors only |
| enum overlay (`#[tag]`, `#[untagged]` niches) | the tag is `const`; payload fields need the matching tag | a whole value built by a constructor |

- `const` blocks assignment but not initialisation: `ffi.new` of a `C_READ_ONLY` type, or zero-filling a niche type
  (`Entity`'s zero index is the `None` niche), would make an invalid value. That's why scripts only get the raw
  constructor for niche-free, writable types. Generated wrappers (D.2, A.4 output slots) still initialise overlays from
  bytes Rust wrote, which are valid by construction.
- Library invariants (`Dir3` stays unit length) are kept by Rust constructors; how native constructors check them is
  left to implementation.
- Nested struct fields of by-value cdata return copies, never `T &`: LuaJIT doesn't anchor the parent.

## C. Batched iteration

Rust keeps the matching (`QueryState`) and the access claims, and fills one batch per table or archetype. Lua makes
`ReflectReference`s from it with filled caches (`address = base + row * size`), so a query row is the same reference as a
`get_component` result, and the JIT sinks it.
```rust
#[repr(C)] struct Batch { len: u32, entities: *const Entity, rows: *const u32 /* null: dense */, terms: [TermSlot; 0] }
#[repr(C)] struct TermSlot { base: *mut u8 /* null: Option<&T> absent */, changed: *mut Tick, added: *mut Tick }
```
- **Scripts only get the iterator** (`for e, t, v in query(T, V)`), never `batch`, `row` or a column pointer: raw
  arrays would allow unguarded segfaults. The batch lives in an upvalue (I3) (C1).
- Dense queries go per table. Any sparse term or filter goes per archetype (`rows` indexes the table), with Rust filling
  per-entity addresses for sparse terms.
- `Changed`/`Added`: per-row tick comparisons in Lua, with u32 wrapping.
- The same internal batching covers `Children` and event buffers.

## D. C thunks

A C thunk is an `extern "C"` function generated per registered function whose arguments and return are all native
types. Lua calls it with a C call: compiled into the trace, no `lua_State`, no `ScriptValue`. Prototypes are typed,
one per signature, generated from each argument's `CType` (D1).

The runtime's own C functions (retain and release, the epochs, batch fill, refresh) stay internal. A public C API
is only introduced where it simplifies the code or moves logic into core (D3).

JIT constraints ([`lj_crecord.c`](https://github.com/LuaJIT/LuaJIT/blob/v2.1/src/lj_crecord.c#L1179-L1181),
[`lj_opt_sink.c`](https://github.com/LuaJIT/LuaJIT/blob/v2.1/src/lj_opt_sink.c#L121-L126)):
- a C call compiles only if every argument and the return are numbers, pointers or enums: structs by value abort the
  trace (`NYICALL`);
- any cdata whose pointer is passed to a C call can't be sunk: it becomes a real GC allocation.

### D.1 Naive: structs by pointer
```c
int bms_vec3_scale(const Vec3C* a, float s, Vec3C* out);
```
```rust
#[no_mangle] unsafe extern "C" fn bms_vec3_scale(a: *const Vec3, s: f32, out: *mut Vec3) -> i32 {
    out.write(Vec3::scale(*a, s));     // a typed read: I4 must hold
    C_DONE                             // status code; panics are caught and returned as an error code
}
```
```lua
Vec3.scale = function(a, s) local out = Vec3(); C.bms_vec3_scale(a, s, out); return out end
```
- Scalars go in registers; struct arguments are a reference's cached address or a by-value cdata's own address.
- Every call allocates `out`, and every by-value argument passed by pointer is materialised: neither can be sunk.
- At most one `&mut` argument; the others are copied first, so nothing aliases it.
- Functions with any non-native argument use the erased tier; a native implementation (E) is picked over the C thunk.

### D.2 Upgrade: flattened arguments and a result scratch
Struct arguments are passed field by field as scalars, and the result goes into a scratch allocated once per wrapper.
The wrapper then copies it into a fresh value, which the JIT can sink:
```c
int bms_vec3_scale(float a_x, float a_y, float a_z, float s, Vec3C* scratch);
```
```lua
local SCRATCH = Vec3()                                -- allocated once; escapes, never freed
Vec3.scale = function(a, s)
  C.bms_vec3_scale(a.x, a.y, a.z, s, SCRATCH)         -- nothing points at `a`: it stays sinkable
  return Vec3(SCRATCH)                                -- copy-construct from loads: sinkable
end
```
- Reusing `SCRATCH` is safe: a C thunk never runs Lua code, so nothing re-enters the wrapper before the copy.
- The wrapper constructs the overlay, scripts don't: the bytes come from Rust, and initialisation may fill `const`
  fields.
- Flattening is generated from the layout's field list. Kept by pointer: `&mut` arguments, references (an address into
  the world, not an allocation), enum overlays, and types too large for the C call's argument limit.
- Scalar returns (`length() -> f32`) need no scratch.

Micro benchmark (two chained `Vec3` scales per iteration, LuaJIT 2.1 as vendored by `luajit-src`, x86-64):

| variant | ns/iter | bytes allocated/iter |
|---|---|---|
| generic `(void**, void*)` ABI, new `out` | 41.5 | 56 |
| D.1 typed, structs by pointer, new `out` | 39.6 | 56 |
| D.2 typed, flattened, scratch | 4.3 | 0 |
| native body (E) | 2.3 | 0 |

The allocation was nearly all of the cost; the typed ABI alone barely helps. IR dumps confirm D.2's allocations are
sunk and D.1's are not.

## E. Native implementations

A registered function can carry a body written in the script language itself. It's a third implementation next to the
erased one (always there) and the C thunk (D), opt-in per function and per language, and it's built early: on its own
it removes the call from hot maths (E1).
```rust
struct FunctionEntry {
    erased: DynamicScriptFunction,               // always present
    thunked: Option<CThunk>,                     // D: generated when every argument is a native type
    native: HashMap<LanguageId, NativeImpl>,     // E: opt-in
}
struct NativeImpl { source: Cow<'static, str> }  // a hand-written body
```
```lua
-- metatype built once per type: the best implementation wins, scripts can't tell which
mt.__add       = native.add    or c_thunk_wrapper(thunked.add)    or erased_call("add")
methods.length = native.length or c_thunk_wrapper(thunked.length) or erased_call("length")
```
| layer | concept | provided by | cost | semantics |
|---|---|---|---|---|
| erased | today | always | C to Rust call | Rust |
| thunked | D | generated | C call to a C thunk | Rust |
| native | E | hand-written, per language | inline: no call, temporaries sunk | a hand-written copy |

Where bodies live (E2):
- the important ones ship in the bindings crates, declared through the bindings macro and written in `.lua` files next
  to them;
- anyone can add or replace a body at runtime through the registry.
```rust
#[script_bindings(native(luajit = "natives/vec3.lua"))]   // exact macro shape settled during implementation
impl Vec3 { fn add(a: Vec3, b: Vec3) -> Vec3 { a + b } }
```
```lua
-- natives/vec3.lua
return { add = function(a, b) return Vec3(a.x + b.x, a.y + b.y, a.z + b.z) end }
```
Rules a native body follows:
- it obeys the JIT rule (plain Lua, no varargs, no C to Rust calls);
- it touches only native fields, and builds values only through constructors B allows;
- it never creates references (A): it works on by-value cdata or through field loads of existing references.

Bodies are written by hand; there's no generated variant (E4) and no separate drift check (E3). The test suite covers
them: each native body gets a script test against a known result. Basic float ops (`+ - * /`, `sqrt`) match f32
exactly when computed in double and rounded on store; fused or transcendental ops may not, so tests should cover them.

---

## Use cases
What scripts actually write, which code runs, and what changes. "Call" refers to the three crossing kinds in §0: a C to
Rust call (µs, the trace stops), a C call (tens of ns), no call (a load).

| # | use case | today, per access | new, per access | concepts |
|---|---|---|---|---|
| U1 | query loop over plain components | C to Rust call per field + `ScriptValue` boxing | loads and stores | C, A.2, B |
| U2 | `get_component` then field access | C to Rust call + userdata, then C to Rust call per field | one C call, then loads | A.6 (1), D |
| U3 | resource or callback argument | C to Rust call per field | one refresh per callback, then loads | A.6 (2, 4) |
| U4 | math on plain values | C to Rust call + allocation per operator | C call per operator (D), or inline (E) | B, D, E |
| U5 | `Changed<T>` / `Added<T>` filters | Rust filter in the C to Rust call | tick compare in Lua | C |
| U6 | enum payload with an overlay | C to Rust call per field | tag compare + load | A.3, B |
| U7 | `Vec`/map/`String` fields | C to Rust call | C to Rust call (unchanged) | A.3 (erased) |
| U8 | script-created non-plain value | `Arc` allocation | allocator slot + strong count | A.4, [01](01_allocator.md) |
| U9 | value stored across calls | `ScriptValue` holding an `Arc` | `ScriptValue` holding a `StrongRef` | A.4 |
| U10 | structural change inside a loop | no extra cost | the next access refreshes (C call), then loads | §0 epochs |

### U1 Query loop over plain components (the bench's hot path)
```lua
for e, t, v in query(Transform, Velocity) do
  t.translation = t.translation + v.linear * dt
end
```
- `query` makes one C call per table (`Batch`, C). Each row is a `ReflectReference` with `address = base + row * size`,
  sunk by the JIT ([02](02_reflect_reference.md)).
- `t.translation` and `v.linear` are typed loads (B); `+` and `*` are C thunks (D) or native bodies (E) on by-value
  `Vec3`s; the assignment is a `memcpy` plus a change-tick store.
- Gain: no C to Rust call per entity at all. Not measured on its own (see "Measured value" for what the bench covers).

### U2 One entity, one component
```lua
world.get_component(e, Health).current = 10
```
- Crossing 1: one C call (`get_component` as a C thunk) returns a reference with a filled cache; the store is a typed store.
- Erased `get_component` (no C thunk yet) still works: an empty cache, filled on first access (R6).
- Gain: one C call instead of a C to Rust call, a userdata allocation and a second C to Rust call for `__newindex`.

### U3 Resources and callback arguments
```lua
local time = bms.time                      -- global: made once on import
function on_update(rows) local dt = time.delta_secs end
```
- Crossing 2: `context` moves on every callback, so the first access per callback refreshes (one C call), the rest are
  loads. Crossing 4 (system params, events) arrives pre-filled: loads from the first access.
- Gain: one call per callback instead of one per access.

### U4 Math on plain values
```lua
local dir = (target - pos):normalize() * speed
```
- By-value cdata (B), no allocator slot. Each operator is the best implementation registered for it:
  - a C thunk (D): one C call into glam;
  - a native body (E): `__add` inlined into the trace as loads, three adds and a sunk `CNEW`.
- Gain: no per-operator allocation or C to Rust call; with E, no call at all.

### U5 Change detection
```lua
for e, t in query(Transform, Changed(Transform)) do ... end
```
- `TermSlot.changed` points at the tick column; Lua compares `changed[row]` against the system's last run (u32 wrapping).
- Writes in U1–U3 store `THIS_RUN` into the tick, so `Changed<T>` keeps working for Rust systems too.
- Open item: the column summary tick.

### U6 Enum payload with an overlay
```lua
local p = target.Point     -- cache stops at the enum, variant = TAG_Point
p.x = 1                    -- epochs ok, tag ok → store
```
- A tag mismatch is an error (as today), not a refresh. One guarded enum step per path.
- Gain: two loads and a compare instead of a C to Rust call.

### U7 Dynamic containers and strings
```lua
inv.items[3].count = 5     -- Vec index: unstable step
player.name = "bob"        -- String: not admitted by B
```
- The cache stops at the stable prefix (`&inv.items`); the rest walks through reflection in the erased tier.
- `inv.items[3]` has a dynamic path: a counted slot, released when the Lua reference dies (R2).
- Gain: only the world lookup is skipped. Speed is roughly today's; correctness is unchanged. A guarded `Vec` step is
  the next candidate if this shows up in profiles.

### U8 Script-created non-plain values
```lua
local name = Name.new("bob")           -- Rust allocate(): slot, strong 0 → pushed as cdata, retained → 1
world.insert_component(e, Name, name)  -- erased call: Rust reads the ReflectReference, clones the value in
name = nil                             -- finaliser → release → 0 → freed, generation += 1
```
- Same speed class as today (C to Rust calls). What changes is that the reference is `Copy` plain data, and a stale id is an
  error instead of a dangling pointer (I5).

### U9 Values stored across calls
```lua
world.send_event(Damaged { target = e, amount = 10 })   -- payload becomes a ScriptValue
```
- Messages, script components, curried receivers and user resources hold `ScriptValue::Reference(StrongRef)`: `Clone`
  retains, `Drop` releases.
- Gain: none in speed; it's the ownership model that makes U1–U8 possible with a `Copy` reference.

### U10 Structural changes inside a loop
```lua
for e, h in query(Health) do
  if h.current <= 0 then world.despawn(e) end   -- bumps `structural`
end
```
- After a despawn, every cached address fails its epoch check: the next access refreshes through Rust.
- Cost: a cliff in loops that change structure on most rows. Deferring structural changes (commands) avoids it.

---

## Measured value (engine bench, frame ms, S1 / S2)
Measured on the old experimental stack (views, row cursor, C thunks), not this design. Each scenario is a whole frame mixing
several use cases (U1–U4 at least), so no row isolates one use case; read it as evidence for the concepts, not per-case
gains.

| | S1 | S2 |
|---|---|---|
| main | 15.2 | 23.5 |
| + cached component references (views) | 7.4 | 13.3 |
| + batched iteration | 2.2 | 4.0 |
| C thunks without cached references | 14.1 | 20.6 |

## Decisions
| id | decision | where |
|---|---|---|
| R1 | plain types are by-value cdata, one representation; erased returns use output slots | A.4 |
| R2 | static paths interned; dynamic paths in counted allocator slots | A.3 |
| R3 | weak asset ids; a `StrongRef` keeps a strong handle | A.4 |
| R4 | floating allocations swept at the end of each callback | A.4 |
| R5 | one generic `ReflectReference` ctype, dispatching on `type_index` | A.2 |
| R6 | caches filled lazily | A.5 |
| R7 | derived references from owned values take a count | A.4 |
| D2 | write-through: references stay references, values come from constructors, arithmetic and copies | A.7 |
| L1 | construction and writes follow `FfiField` (`NICHE_FREE`, `C_READ_ONLY`); no marker trait | B |
| L2 | only explicitly registered native types get layouts; no measured offsets | B |
| C1 | scripts get iterators only, never raw arrays | C |
| D1 | typed prototypes: naive first, then flattened arguments with a result scratch | D |
| D3 | no public C API unless it simplifies the code or moves logic into core | D |
| E1 | native implementations come early | E |
| E2 | bodies in the bindings crates via the macro and `.lua` files; the registry can add or replace them | E |
| E3 | no drift checks; script tests cover native bodies | E |
| E4 | no generated bodies; written by hand | E |

## Still open
- **Deferred, R8/R9:** `ScriptValue::Plain` for plain arguments of erased calls, and how Rust reads the ctype id
  (A.8). Waiting on a microbench.
- **Open item:** does a change-tick write from Lua also need Bevy's column summary tick updated?
- **Later:** how native constructors check library invariants such as `Dir3`'s unit length (B).
