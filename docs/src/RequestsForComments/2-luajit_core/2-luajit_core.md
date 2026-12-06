# LuaJIT Core Design

Status: draft, open for comments.

Goal: ECS access from LuaJIT at close to native speed. Rust owns the data and lays out memory; Lua runs the per-entity
logic. The design is LuaJIT-only, but concept A changes `ReflectReference` and the allocator for every language.

| Concept | Summary |
|---|---|
| **A. References** | `ReflectReference` becomes `Copy` plain data with its resolved address cached inline; LuaJIT holds it as cdata |
| **B. Native types** | explicitly registered types get a C layout from the ffi crate, so Lua reads and writes them as memory |
| **C. Batched iteration** | one C call per table fills a batch; Lua turns rows into references |
| **D. C thunks** | registered functions over native types are called through the FFI, not the Lua C API |
| **E. Native implementations** | hand-written Lua bodies for small hot functions, inlined by the JIT |

Code sketches: [01 Allocator](01_allocator.md), [02 ReflectReference](02_reflect_reference.md),
[03 Native implementations](03_native_implementations.md). What scripts gain: [Use cases](#use-cases). What keeps it
sound: [Soundness](#soundness).

---

## 0. Foundation

### Crossings
Every Lua → Rust interaction is one of three kinds. Costs are per call on x86-64, LuaJIT 2.1:

| term | mechanism | cost |
|---|---|---|
| **C to Rust call** | a `lua_CFunction` called through the Lua C API; arguments and results go through `ScriptValue` | ~0.3–2 µs; the trace stops |
| **C call** | an `extern "C"` function called through the FFI; arguments are numbers and pointers | ~2 ns (D.2) to ~20 ns with a result allocation (D.1); compiled into the trace |
| **no call** | an FFI load or store | ~1 ns |

A **C thunk** is a generated `extern "C"` function that a C call goes to (D). A **native type** is a type registered
with a C layout (B).

### JIT rule
Hot code must stay inside a compiled trace:
- metamethods are Lua functions doing only FFI loads and stores, C calls and Lua calls: no C to Rust calls, no varargs;
- C thunks never touch the `lua_State` and never run script code;
- a C call compiles only if every argument and the return value is a number, pointer or enum: a struct by value aborts
  the trace ([`lj_crecord.c`](https://github.com/LuaJIT/LuaJIT/blob/v2.1/src/lj_crecord.c#L1179-L1181));
- a cdata whose pointer is passed to a C call is never allocation-sunk
  ([`lj_opt_sink.c`](https://github.com/LuaJIT/LuaJIT/blob/v2.1/src/lj_opt_sink.c#L121-L126)).

### Invariants
| # | invariant | enforced by |
|---|---|---|
| I1 | a cached address is used only while its epochs are current | an epoch check before every typed load and store |
| I2 | no Rust reference is alive while Lua runs | Rust claims, reads the address, releases; only the address escapes |
| I3 | scripts never hold raw pointers or raw ctypes | references are opaque (A.2); batches and ctypes live in upvalues; the script boundary ([Soundness](#soundness)) |
| I4 | Rust never reads an invalid bit pattern | stores only through field types; `const` fields for types that could break (B) |
| I5 | a reference to a freed allocation is an error, never UB | generational allocation ids (A.4) |

### Epochs
Two counters decide whether a cached address may be used:
```rust
static STRUCTURAL: AtomicU64;     // bumped under exclusive access by anything that can move or free memory a
                                  // base points into: archetype moves, despawns, column reallocation,
                                  // resource insert/remove, Assets<T> insert/remove
struct LuaState { context: u64 }  // bumped every time Rust enters script code; starts at 0, nothing is cached at 0
```
```lua
local STRUCTURAL = ffi.cast("const uint64_t*", C.bms_structural_epoch())   -- read once at startup
local CONTEXT    = ffi.cast("const uint64_t*", C.bms_context_epoch(state))
local function current(c)   -- cost: 3 loads + 3 compares; hoisted out of loops that make no C call
  return c.address ~= 0 and c.structural == STRUCTURAL[0] and c.context == CONTEXT[0]
end
```
- `structural` covers what the world does to rows. Structural changes reachable from scripts go through a global write
  claim; `as_unsafe_world_cell` bypasses that, so CI runs a mode that re-resolves every cached address.
- `context` covers everything else Rust might do between two script entries: a reference resolved in one callback is
  re-resolved, and re-claimed, in the next.
- A loop that makes a C call reloads the epochs every iteration: LuaJIT assumes the call may have written them.
- The converse: Rust that runs inside Lua without a call in the trace (`ffi.gc` finalisers, mlua userdata `Drop`,
  hooks) must never move rows, free slots or bump an epoch, since a hoisted check would miss it.

---

## A. References

### A.1 Today
A reference is an identity plus a path; it never stores an address:
```rust
pub struct ReflectReference { base: ReflectBaseType /* type_id + base_id */, reflect_path: ParsedPath /* Vec */ }
pub enum ReflectBase { Component(Entity, ComponentId), Resource(ComponentId), Owned(ReflectAllocationId /* Arc */), Asset(UntypedHandle, ComponentId) }
```
Every access repeats the same steps, whatever the base:
```
claim access → base to a pointer → walk the path → operate on a dyn PartialReflect → release
```
```lua
t.translation.x = 5
-- today: __index (C to Rust call) → a new userdata for t.translation → __newindex (C to Rust call)
--        each call: claim, world lookup, path walk, ScriptValue conversion, release
```

### A.2 The new `ReflectReference`
```rust
// before: heap-backed, not Copy, a userdata in Lua
pub struct ReflectReference { base: ReflectBaseType, reflect_path: ParsedPath }

// after: plain data, Copy, a cdata in Lua
#[repr(C)] #[derive(Clone, Copy)]
pub struct ReflectReference {
    pub cache: AddressCache,     // read by Lua
    pub type_index: u32,         // read by Lua: interned TypeId of the value at the end of the path
    pub flags: u32,              // read by Lua: READ_ONLY
    pub base: ReflectBase,       // opaque to Lua
    pub path: PathRef,           // opaque to Lua (A.3)
}
#[repr(C)] #[derive(Clone, Copy)]
pub struct AddressCache {
    pub address: usize,          // 0 = empty; the address at the end of the stable prefix (A.3)
    pub changed_tick: usize,     // &mut Tick written on stores, 0 for owned values
    pub structural: u64,         // epochs when resolved (I1)
    pub context: u64,
    pub variant: u32,            // expected enum tag at `address`, NO_GUARD otherwise (A.3)
}
#[repr(C, u8)] #[derive(Clone, Copy)]
pub enum ReflectBase {
    Component(Entity, ComponentId),
    Resource(ComponentId),
    Owned(AllocationId),                  // was an Arc (A.4)
    Asset(UntypedAssetId, ComponentId),   // was a strong handle; weak now (A.4)
}
```
Scripts see an opaque ctype; the runtime reads and writes through a private view of the same bytes:
```lua
ffi.cdef[[
typedef struct { uintptr_t address, changed_tick; uint64_t structural, context; uint32_t variant; } AddressCache;
typedef struct { const uint64_t __bms[W]; } ReflectReference;          // public: no writable byte, 8-aligned
typedef struct { AddressCache cache; uint32_t type_index, flags; uint8_t identity[N]; } ReflectReferenceView;
]]  -- W, N and every offset are checked against Rust at startup
local VIEW   = ffi.typeof("ReflectReferenceView*")   -- upvalue of the runtime only
local REF_CT = ffi.metatype("ReflectReference", { __index = index, __newindex = newindex })

local v = ffi.cast(VIEW, r)   -- cost: none, a reinterpretation; r stays sunk
```
Why opaque: a named struct field takes priority over `__index`/`__newindex`. With the fields public, any script could
write `r.cache.address = 0xdead` or `r.flags = 0` and the next typed store would hit that address (verified). With the
opaque ctype, `r.__bms[0] = 1` is "attempt to write to constant location" and every other key reaches the metamethods.
- `uint64_t`, not `uint8_t`: an `uint8_t` array has alignment 1, and Rust reads the bytes as an 8-aligned struct.
- `r.__bms[i]` and `tostring(r)` reveal addresses to scripts: an information leak, not a memory hole.
- One generic ctype for every reference; its metamethods dispatch on `type_index` (R5).
- Rust reads a reference without decoding, after checking the cdata's ctype (SF1):
  `*(lua_topointer(l, idx) as *const ReflectReference)`.
- Copies are bytewise on both sides, and a reference built inside a trace is allocation-sunk.

### A.3 Paths
A cached address is valid only through steps whose offset depends on the type alone:

| step | cached? | why |
|---|---|---|
| struct field, tuple field, fixed array element | yes: `address + offset` | the offset is fixed per type |
| enum payload, enum has an overlay | up to the enum; each access checks the tag | the variant can change without an epoch moving |
| enum payload without an overlay, `Vec`/map entry, `Box`, `Arc` | no | the buffer, variant or pointee can change |

The cache holds the address at the end of the **stable prefix**; the rest of the path is walked through reflection on
each access.
```lua
local p = t.translation   -- stable step: p.cache.address = t.cache.address + 0, no call
local c = inv.items[3]    -- unstable step: c.cache.address = &inv.items (the prefix); [3] is walked on each access
local q = target.Point    -- guarded step: q.cache.address = &target, q.cache.variant = TAG_Point
q.x = 1                   -- loads the tag at q.cache.address: Point → store, otherwise an error (as today)
```
One guarded step per path; for an enum inside an enum payload, the cache stops at the first one.

Paths are interned when bounded, and counted when not (R2):
```rust
#[repr(C, u8)] #[derive(Clone, Copy)]
pub enum PathRef {
    Static(PathId),          // `translation.x`: interned forever; bounded by the shapes of types
    Dynamic(AllocationId),   // `items[i].count`, `map["k"]`: a ParsedPath in a counted allocator slot (A.4)
}
```
Interning `items[i]` forever would leak about 150 B per distinct path, without bound for growing `Vec`s or generated map
keys. A dynamic path costs a retain and a finaliser per Lua reference, only on paths that are erased anyway. Native
types (B) have no dynamic steps: they hold no `Vec` or map, and their fixed arrays are `base + i * size`.

### A.4 Ownership
```rust
// before: the reference owns the value
pub struct ReflectAllocationId { value: Arc<dyn AllocatedValue> }

// after: the reference holds a generational id; the allocator owns the value
#[repr(C)] #[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct AllocationId { index: u32, generation: u32 }
struct Slot { generation: u32, strong: AtomicU32, born: u64, claims: SharedClaims, value: Option<Box<dyn PartialReflect>> }
```
A slot is freed when its count reaches 0; its generation then bumps, so every copy of the old id becomes an error (I5).
Three kinds of holder take a count:

| holder | retains | releases |
|---|---|---|
| a Lua cdata with an `Owned` base or a `Dynamic` path | when pushed: a C call | its `ffi.gc` finaliser |
| `ScriptValue::Reference(StrongRef)` | `Clone` | `Drop` |
| nobody yet (just allocated) | — | the sweep, at the end of each callback (R4) |

```lua
local v = Thing.new()       -- Rust allocates (count 0) → pushed, retained → 1
local w = v.inner           -- derived reference, same slot → 2 (R7)
v = nil; collectgarbage()   -- → 1: w keeps the value alive
w = nil; collectgarbage()   -- → 0: freed, generation + 1
```
```rust
pub enum ScriptValue { .., Reference(StrongRef), .. }
pub struct StrongRef(ReflectReference);   // Clone retains, Drop releases: the Owned slot, the Dynamic path slot,
                                          // or the asset's strong handle
```
- Counts only exist for owned values of non-native types and for dynamic paths, both erased paths already.
  Component, resource and query references carry no count and no finaliser.
- Derived references count too, so `Thing.new().inner` never fails depending on when the GC runs.
- Assets are weak: an unloaded asset is an access error. A `StrongRef` to an asset retains a strong `UntypedHandle` in a
  counted handle table, so a stored reference keeps its asset loaded (R3).
- `born` keeps the sweep from freeing a value allocated during the current call before it reaches a holder.
- A release that reaches 0 only queues the slot; the sweep frees it. The GC runs finalisers inside any Lua
  allocation, including while Rust holds `&mut ReflectAllocator` mid C to Rust call.
- An owned value is written in place (`try_apply`), never re-boxed: caches hold the `Box`'s address.

**Native values aren't allocations (R1).** `Vec3(1, 2, 3)` is a by-value cdata owned by the Lua GC: no slot, no
count, sunk inside traces. When Rust needs one:
- a C thunk reads it directly (D);
- an erased call copies it into a floating slot, writes it back for `&mut`, and the sweep frees the slot.

An erased function that returns a native value can't create cdata through the Lua C API, so its generated wrapper
passes an **output slot** for Rust to fill:
```lua
-- before: Rust allocated a slot and returned a reference to it
-- after:
local function spawn_point(name)        -- spawn_point(name: String) -> Vec3, erased
  local out = Vec3()                    -- cost: a GC allocation (out escapes into the call)
  rust_fn(out, name)                    -- C to Rust call; Rust writes through lua_topointer(l, 1)
  return out
end
```
- One output slot per native value in the return; numbers, strings and references are pushed as usual.
- `rust_fn` is only reachable through the wrapper's upvalue: a script passing a string would make Rust write into it.
- Rust writes the result last, just before returning. Types known only at runtime use a per-state `RET` buffer and
  `ffi.copy`.
- A startup check reads a known `Vec3` through `lua_topointer`; LuaJIT 2.0 returned the object header instead.

### A.5 Reads
Each field picks its tier on the same reference:
```lua
mt.__index = function(r, k)
  local v = ffi.cast(VIEW, r)
  local field = FIELDS[v.type_index][k]     -- { offset, ptr_ct, reference, store }; folds when k is a constant
  if field ~= nil and current(v.cache) then
    if field.reference then                 -- a native struct field: a child reference (A.6)
      return child(r, field)                -- cost: none once sunk
    end
    return ffi.cast(field.ptr_ct, v.cache.address + field.offset)[0]   -- cost: 1 load
  end
  return erased_get(r, k)                   -- C to Rust call; refreshes the cache in place
end
```
```rust
fn erased_get(r: &mut ReflectReference, key: ScriptValue) -> Result<ScriptValue, InteropError> {
    // claim as today; start from r.cache.address if current, else resolve fully and refresh r.cache;
    // walk the rest of the path; into_script_erased
}
```
A stale reference never fails: it re-resolves and continues. Caches are filled lazily, on first access (R6); C thunks,
query rows and callback arguments arrive filled because Rust resolved them anyway.

### A.6 Writes: write-through (D2)
> **Reading through a reference gives a reference. Reading through a value gives a value. Leaf scalars are numbers.**
> Values come only from constructors, arithmetic and explicit copies.

```lua
local t = world.get_component(e, Transform)
t.translation.x = 5                -- t.translation is a reference (sunk); .x = 5 stores into the component
local p = t.translation; p.y = 1   -- writes the component: hoisting a reference is safe
local v = t.translation * 2        -- arithmetic: a value
local c = t.translation:copy()     -- an explicit value
other.translation = t.translation  -- assignment copies the bytes
```
```lua
mt.__newindex = function(r, k, x)
  local v = ffi.cast(VIEW, r)
  local field = FIELDS[v.type_index][k]
  if field == nil or not field.store or bit.band(v.flags, READ_ONLY) ~= 0 or not current(v.cache) then
    return erased_set(r, k, x)                                      -- C to Rust call: claims, checks, refreshes
  end
  ffi.cast(field.ptr_ct, v.cache.address + field.offset)[0] = x     -- cost: 1 store; LuaJIT rejects const fields
  ffi.cast(TICK_PTR, v.cache.changed_tick)[0] = THIS_RUN[0]         -- cost: 1 store; keeps Changed<T> working
end
```
Why a typed store is sound:
- **Stale addresses (I1):** `current` runs before every store; a stale cache goes through `erased_set`.
- **Claims:** only a resolve that took the claim fills a cache, and the cache dies with the callback (`context`).
  Rust code that borrows the value and calls back into Lua bumps `context`, so the reference re-resolves and re-claims,
  and fails if the access conflicts.
- **Aliasing (I2):** Rust borrows only during C calls and C to Rust calls, while Lua is suspended.
- **Read-only access:** references from `query(&T)` or a read-only resource carry `READ_ONLY`; their writes go to
  `erased_set`, which rejects them.
- **Bit validity (I4):** stores go through the field's C type; fields that could break validity are `const` (B).
  LuaJIT rejects a whole-struct store into any struct with a `const` member, even a valid value or a table
  (`c.dir = Dir3(...)`, `c.dir = {0, 0, 0}`: verified), so such fields have `store = false` and go to `erased_set`.
- **Change ticks:** every typed store writes `changed_tick`. Open: whether Bevy's column summary tick also needs it.

`get_component(e, T).x = new(V).x`, by type of `x`:

| `x` | right-hand side | left-hand side |
|---|---|---|
| `f32` | 1 load → a Lua number | 1 store + tick |
| `Vec3` (native) | a reference to the field | 12-byte copy + tick |
| `String` (not native) | erased: `ScriptValue::Reference` | erased: `from_script_erased` clones it, then `try_apply` |
| any, left-hand side stale | as above | `erased_set` re-resolves, then stores |

### A.7 Crossings
References reach Lua in four ways; each fills the cache differently.
```lua
local t    = world.get_component(e, Transform)   -- 1. return value
local time = bms.time                            -- 2. namespace global, made on import
local p    = t.translation                       -- 3. walking an existing reference
function on_update(time, rows) end               -- 4. callback arguments (system params, events, observers)
world.insert_component(e, Transform, t)          -- Lua → Rust: FromScript reads the bytes, cache included
```
| crossing | made by | cache on arrival |
|---|---|---|
| 1. return value | a C thunk / an erased function | filled / empty, filled on first access |
| 2. namespace global | the `NamespaceValue` maker | empty; stale again every callback (one refresh per callback) |
| 3. walking | `push_path` from the parent | parent + offset, or the parent's prefix |
| 4. callback arguments | Rust, which just resolved them | filled |
| Lua → Rust | `FromScript` | whatever Lua holds; Rust skips the world lookup when it's current |

`bms.world` is a `ScriptValue::Type`, not a reference.

### A.8 Deferred
- **R8:** carry native arguments of erased calls as bytes in a `ScriptValue::Plain` variant instead of floating slots.
  Waits for a microbench (`insert_component` with a native value) showing the slot matters.
- **R9:** with R8, read a cdata's ctype id from LuaJIT's `GCcdata` header, or tag native arguments in the Lua wrapper.

---

## B. Native types

```lua
-- before: Vec3 is a userdata reference into an allocator slot
local v = Vec3.new(1, 2, 3)   -- C to Rust call + slot allocation
v.x = 5                       -- C to Rust call
-- after: Vec3 is a C struct
local v = Vec3(1, 2, 3)       -- sunk inside a trace: no allocation, no call
v.x = 5                       -- 1 store
```
Only explicitly registered types get a C layout (L2). The layout comes from the ffi crate: `unsafe_c_overlay!`
generates a `#[repr(C)]` mirror checked against the Rust type at compile time, and `FfiField` describes what C may do
with it. A native type is `Copy`, has no `Drop` and has no pointer fields.

What scripts may do follows from `FfiField`, with no extra marker trait (L1):

| `FfiField` | example | stores from Lua | constructed by scripts through |
|---|---|---|---|
| `NICHE_FREE`, not `C_READ_ONLY` | `f32`, `Vec3`, `Quat` | yes | the raw ctype: `Vec3(1, 2, 3)` |
| `C_READ_ONLY` | `NonZeroU32`, `Dir3` (`#[read_only]`) | no: the fields are `const` | a Rust constructor (C thunk) or a validating native constructor |
| has niches | `bool`, `Entity` | `bool` only: LuaJIT stores 0 or 1; niche fields (`NonZero`, `Entity`'s row) are `const` | a Rust constructor |
| enum overlay (`#[tag]`, `#[untagged]`) | `Option<Entity>` | payload only, with the matching tag | a Rust constructor |

```lua
d.x = 5                             -- Dir3: LuaJIT error "attempt to write to constant location"
local d = Dir3C(0, 0, 5)            -- not exposed: const blocks stores, not initialisation (a non-unit Dir3)
local n = ffi.new("NonZeroU32C")    -- not exposed: zero-filled, an invalid value
```
- Generated wrappers (A.4 output slots, D.2) still initialise any overlay from bytes Rust wrote, which are valid.
- A struct field of a by-value cdata reads as a copy (`v.inner`), never a `T &`: LuaJIT doesn't keep the parent alive.
- Open: how native constructors check library invariants such as `Dir3`'s unit length.

---

## C. Batched iteration

```lua
-- before: Rust builds a Lua table of results, one userdata per component
for _, result in pairs(world.query():component(Transform):component(Velocity):build()) do
  local t, v = result:components()[1], result:components()[2]   -- C to Rust calls, allocations
end
-- after: Rust fills one batch per table; Lua makes references
for e, t, v in query(Transform, Velocity) do ... end
```
```rust
#[repr(C)] struct Batch { len: u32, entities: *const Entity, rows: *const u32 /* null: dense */, terms: [TermSlot; 0] }
#[repr(C)] struct TermSlot {
    column: *mut u8,                     // null: an absent Option<&T>
    changed: *mut Tick, added: *mut Tick,
    template: ReflectReference,          // base, type_index and flags (READ_ONLY for &T), prepared by Rust
}
```
```lua
-- inside the iterator, per row; the batch is an upvalue scripts can't reach (I3)
if STRUCTURAL[0] ~= batch.structural then return on_structural_change() end   -- SF2; hoisted if the body makes no C call
-- per term
local r = REF_CT(term.template)                          -- copy: sunk
local v = ffi.cast(VIEW, r)
v.cache.address      = term.column + row * SIZE          -- cost: a multiply-add
v.cache.changed_tick = term.changed + row * TICK_SIZE
v.cache.structural   = batch.structural                  -- the batch's epoch, never STRUCTURAL[0]
patch_entity(v, batch.entities[row])                     -- one store at a startup-checked offset in `identity`
```
A structural change in the loop body (`world.spawn`, `world.despawn`) can reallocate the columns and the entity list
the batch points into. The per-row check stops the iterator from reading them; stamping the batch's epoch makes a
reference built from them stale rather than current.
- One C call per table (dense) or per archetype (any sparse term or filter; `rows` indexes the table).
- `Changed`/`Added` compare `changed[row]` with the system's last run in Lua, with `u32` wrapping.
- Scripts only get the iterator: handing them columns would allow unguarded out-of-bounds access (C1).
- `Children` and event buffers use the same batches internally.

---

## D. C thunks

A C thunk is generated for every registered function whose arguments and return value are native types. Its prototype
is typed, generated from each argument's `CType` (D1). The runtime's own C functions (retain and release, epochs, batch
fill, refresh) stay internal; a public C API is added only where it simplifies the code or moves logic into core (D3).

### D.1 Naive: structs by pointer
```c
int bms_vec3_scale(const Vec3C* a, float s, Vec3C* out);
```
```rust
#[no_mangle] unsafe extern "C" fn bms_vec3_scale(a: *const Vec3, s: f32, out: *mut Vec3) -> i32 {
    out.write(Vec3::scale(*a, s));     // a typed read: I4 must hold
    C_DONE                             // status code; panics are caught and returned as an error
}
```
```lua
Vec3.scale = function(a, s)
  local out = Vec3()                   -- cost: a GC allocation (its pointer escapes)
  C.bms_vec3_scale(a, s, out)          -- cost: ~20 ns; a sunk `a` is materialised to pass its pointer
  return out
end
```
- Struct arguments are a reference's cached address or a by-value cdata's own address.
- At most one `&mut` argument; the others are copied first.
- A function with any non-native argument stays erased; a native implementation (E) is preferred over the C thunk.

### D.2 Flattened arguments and a result scratch
```c
int bms_vec3_scale(float a_x, float a_y, float a_z, float s, Vec3C* scratch);
```
```lua
local SCRATCH = Vec3()                            -- allocated once per wrapper
Vec3.scale = function(a, s)
  C.bms_vec3_scale(a.x, a.y, a.z, s, SCRATCH)     -- cost: ~2 ns; nothing points at `a`, so it stays sunk
  return Vec3(SCRATCH)                            -- copy from loads: sunk
end
```
- Reusing `SCRATCH` is safe: a C thunk never runs Lua code, so nothing re-enters the wrapper before the copy.
- Flattening is generated from the overlay's fields. Passed by pointer instead: `&mut` arguments, references (an address
  into the world, not an allocation), enum overlays, and types with more fields than a C call takes.
- Scalar results (`length() -> f32`) are returned directly.
- References returned by a C thunk (`get_component`) use the same scratch: `REF_CT(SCRATCH_REF)`.

Micro benchmark, LuaJIT 2.1 as vendored by `luajit-src`, x86-64, 2·10⁷ iterations of:
```lua
local v = scale(scale(base, i * 1e-7), 0.5)   -- two chained calls; the first result feeds the second
sum = sum + v.x + v.y + v.z
```
| variant | ns/iter | bytes allocated/iter |
|---|---|---|
| generic `int (*)(void** args, void* out)`, new `out` | 41.5 | 56 |
| D.1 | 39.6 | 56 |
| D.2 | 4.3 | 0 |
| native body (E) | 2.3 | 0 |

The cost was the allocation, not the ABI. IR dumps show D.2's allocations sunk and D.1's not.

---

## E. Native implementations

```lua
-- before (D.2): a C call per operator
local d = a + b * 2       -- 2 C calls, ~4 ns
-- after (E): Lua bodies inlined into the trace
local d = a + b * 2       -- 6 float operations, no call
```
A registered function can carry a hand-written body in the script language, next to its erased implementation and its
C thunk. The metatable takes the cheapest one:
```rust
struct FunctionEntry {
    erased: DynamicScriptFunction,               // always present
    thunked: Option<CThunk>,                     // D: when every argument is native
    native: HashMap<LanguageId, NativeImpl>,     // E: hand-written, optional
}
```
```lua
mt.__add       = native.add    or c_thunk_wrapper(thunked.add)    or erased_call("add")
methods.length = native.length or c_thunk_wrapper(thunked.length) or erased_call("length")
```
Bodies ship in the bindings crates, declared through the bindings macro and kept in `.lua` files; the registry can add
or replace them at runtime (E2):
```rust
#[script_bindings(native(luajit = "natives/vec3.lua"))]   // exact macro shape settled during implementation
impl Vec3 { fn add(a: Vec3, b: Vec3) -> Vec3 { a + b } }
```
```lua
-- natives/vec3.lua
return { add = function(a, b) return Vec3(a.x + b.x, a.y + b.y, a.z + b.z) end }
```
- A body follows the JIT rule, touches only native fields, builds values only through constructors B allows, and never
  creates references.
- Bodies are written by hand (E4) and covered by script tests against known results, with no separate drift check (E3).
  `+ - * /` and `sqrt` match f32 exactly when computed in double and rounded on store; fused and transcendental
  operations may not, so their tests matter most.
- Built early (E1): it's small and removes the call from the hottest maths.
- Bodies are trusted code: they run in `NATIVE_ENV`, which holds the raw ctypes. `set_native` is a Rust API only,
  never a reflected function scripts can call.

---

## Soundness
Scripts are untrusted: no Lua a script can write may cause UB. Trusted: Rust, the runtime's Lua (metatables,
wrappers, iterators), native bodies (E).

### Script boundary
Everything in this RFC assumes scripts can't reach the FFI or inspect closures. Before any script runs, the runtime
captures what it needs into upvalues and removes:

| removed | because |
|---|---|
| `ffi` | `ffi.cast` and `ffi.new` reach any address and any ctype: `cdef`s are global to the state |
| `debug` | `debug.getupvalue` reads the raw ctypes, `VIEW` and batches out of any wrapper |
| `jit.util` | `tracek` returns a trace's constants: a native `Dir3` constructor's trace hands out the raw `Dir3C` ctype (verified) |
| binary chunks in `load`, `loadstring`, `dofile`, `loadfile` | LuaJIT doesn't verify bytecode: crafted bytecode reads and writes memory |

- mlua's `Lua::new()` already leaves out `ffi` and `debug`, but loads `jit` (with `jit.util` through `require`) and
  accepts binary chunks in `load` (verified `load(string.dump(f))`): both are holes in BMS today, independent of this
  RFC.
- What a script can still hold doesn't lead to a ctype: `getmetatable(cdata)` returns the string `"ffi"`, and a
  cdata has no constructor field.
- `unsafe_lua_modules` (`Lua::unsafe_new()`) voids every guarantee here.

### Findings
| # | hole in the earlier draft | fix | where |
|---|---|---|---|
| 1 | named reference fields bypass the metamethods: `r.cache.address = 0xdead` | opaque public ctype, private view | A.2 |
| 2 | an `uint8_t` opaque array is 1-aligned; Rust reads 8-aligned | `const uint64_t __bms[W]` | A.2 |
| 3 | Rust reads cdata bytes without checking the ctype: a `Vec3` passed where a reference is expected reads past its 12 bytes and forges an address | check the ctype id before reading | SF1 |
| 4 | whole-struct stores into a type with a `const` field are rejected by LuaJIT | `store = false`, erased | A.6 |
| 5 | a finaliser frees a slot while Rust holds `&mut ReflectAllocator` | release at 0 queues; the sweep frees | A.4 |
| 6 | re-boxing an owned value leaves current caches dangling | in-place writes only | A.4 |
| 7 | a structural change inside a query loop leaves the batch dangling; references built after it would carry the current epoch | per-row epoch check; references carry the batch's epoch | C, SF2 |
| 8 | adding an asset or removing a resource moves or frees what a base points into, without an epoch | bump `structural` | §0 |
| 9 | `char` listed as a native field: a `uint32_t` store can make a surrogate | not an `FfiField`; table fixed | B |

C thunk arguments are already checked: LuaJIT refuses a `Vec3` cdata, a number or a table for a
`const ReflectReference*` parameter (verified), so finding 3 only affects C to Rust calls.

### Checked, sound
- Typed loads and stores: `current` then the access, with no Rust in between (§0, the finaliser rule).
- Aliasing (I2): Rust borrows end before Lua resumes; a callback from Rust bumps `context`.
- Output slots and `SCRATCH`: reachable only through wrapper upvalues; C thunks never re-enter Lua.
- Counts: only `push_counted` builds a counted reference; scripts can't copy a cdata's bytes into a new one.
- Guarded enum steps: the tag check and the store run in the same metamethod.
- `Dir3`'s unit length is a library invariant (`Dir3::new_unchecked` is safe), so breaking it is a bug, not UB.
  Validity invariants (`NonZero`, `Entity`'s row) are the ones `const` must protect.

---

## Use cases

| # | script | today | new | concepts |
|---|---|---|---|---|
| U1 | query loop over native components | C to Rust call per field | loads and stores | A, B, C |
| U2 | `get_component`, then fields | C to Rust call per access | one C call, then loads | A.7, D |
| U3 | resources, callback arguments | C to Rust call per access | one refresh per callback, then loads | A.7 |
| U4 | maths on native values | C to Rust call + slot per operator | C call (D.2) or inline (E) | B, D, E |
| U5 | `Changed` / `Added` | Rust filter | tick compare in Lua | C |
| U6 | enum payload with an overlay | C to Rust call | tag compare + load | A.3 |
| U7 | `Vec`, map, `String` fields | C to Rust call | C to Rust call | A.3 |
| U8 | script-created non-native value | `Arc` | slot + count | A.4 |
| U9 | value stored across calls | `ScriptValue` with an `Arc` | `ScriptValue` with a `StrongRef` | A.4 |
| U10 | structural change inside a loop | — | next access refreshes | §0 |

**U1: query loop**
```lua
for e, t, v in query(Transform, Velocity) do              -- one C call per table
  t.translation = t.translation + v.linear * dt          -- 2 Vec3 loads (sunk), maths (E), 12-byte store + tick
end
```
No call per entity. A C thunk in the body would cost its call and reload the epochs every iteration; native bodies
avoid both.

**U2: one entity**
```lua
world.get_component(e, Health).current = 10   -- C thunk: one C call, cache filled; then 1 store + tick
```
Erased `get_component` (no C thunk yet) still works: the reference arrives empty and fills on the store.

**U3: resources and callback arguments**
```lua
local time = bms.time                                   -- made once on import
function on_update(rows) local dt = time.delta_secs end -- first access per callback refreshes (C call), then loads
```
Callback arguments arrive filled: loads from the first access.

**U4: maths**
```lua
local dir = (target - pos):normalize() * speed   -- E: inlined, sunk; D.2: one C call per operator, no allocation
```

**U5: change detection**
```lua
for e, t in query(Transform, Changed(Transform)) do ... end   -- per row: 1 tick load + compare in Lua
```
Typed stores write `changed_tick`, so `Changed<T>` also works for Rust systems.

**U6: enum payload**
```lua
local p = target.Point   -- cache stops at the enum, variant = TAG_Point
p.x = 1                  -- 1 tag load + compare, 1 store; a different variant is an error (as today)
```

**U7: dynamic containers and strings**
```lua
inv.items[3].count = 5   -- dynamic path (counted slot); [3] walked by reflection: C to Rust call
player.name = "bob"      -- String is not native: C to Rust call
```
Only the world lookup is saved. A guarded `Vec` step (like the enum tag) is the next step if this shows up in profiles.

**U8: script-created non-native value**
```lua
local name = Name.new("bob")           -- slot, count 0 → pushed, retained → 1
world.insert_component(e, Name, name)  -- erased; Rust clones the value in
name = nil                             -- finaliser → 0 → freed, generation + 1
```
Same speed as today; a stale id is now an error instead of a dangling pointer (I5).

**U9: stored across calls**
```lua
world.send_event(Damaged { target = e, amount = 10 })   -- payload: a ScriptValue holding StrongRefs
```
Messages, script components, curried receivers and user resources hold `StrongRef`s: `Clone` retains, `Drop` releases.

**U10: structural change in a loop**
```lua
for e, h in query(Health) do
  if h.current <= 0 then world.despawn(e) end   -- bumps `structural`
end                                             -- every cached address goes stale: next access refreshes
```
A loop that despawns on most rows refreshes on most accesses. Deferring despawns (commands) avoids it. What the
iterator does after the change is SF2.

---

## Evidence
Engine bench, frame ms. Measured on the earlier experimental stack (views, a row cursor, generic-ABI C thunks), not this
design, and each scenario mixes U1–U4:

| | S1 | S2 |
|---|---|---|
| main | 15.2 | 23.5 |
| + cached component references | 7.4 | 13.3 |
| + batched iteration | 2.2 | 4.0 |
| C thunks without cached references | 14.1 | 20.6 |

C thunks alone barely help: their arguments were still userdata, converted on every call. D.2's micro benchmark is in D.

---

## Decisions
| id | decision | section |
|---|---|---|
| R1 | native values are by-value cdata, one representation; erased returns use output slots | A.4 |
| R2 | static paths interned; dynamic paths in counted slots | A.3 |
| R3 | weak asset ids; a `StrongRef` keeps a strong handle | A.4 |
| R4 | floating slots swept at the end of each callback | A.4 |
| R5 | one generic `ReflectReference` ctype, dispatching on `type_index` | A.2 |
| R6 | caches filled lazily | A.5 |
| R7 | derived references from owned values take a count | A.4 |
| D2 | write-through | A.6 |
| L1 | construction and stores follow `FfiField`; no marker trait | B |
| L2 | only explicitly registered native types get layouts; no measured offsets | B |
| C1 | scripts get iterators, never raw arrays | C |
| D1 | typed prototypes: naive first, then flattened arguments with a result scratch | D |
| D3 | no public C API unless it simplifies the code or moves logic into core | D |
| E1 | native implementations come early | E |
| E2 | bodies in the bindings crates (macro + `.lua` files); the registry can add or replace them | E |
| E3 | no drift checks; script tests | E |
| E4 | no generated bodies | E |

**Open**
- R8, R9: deferred (A.8).
- Whether a change-tick store from Lua also needs Bevy's column summary tick.
- How native constructors check library invariants (`Dir3`).
- SF1: how Rust checks a cdata's ctype before reading it. (a) read `ctypeid` from LuaJIT's private `GCcdata` header
  (6 bytes before the payload with GC64, 2 without), offset checked at startup (R9); (b) the Lua wrapper passes `ffi.istype` results.
- SF2: what a query loop does after a structural change in its body. (a) error: "structural change during iteration,
  use commands"; (b) fetch a fresh batch and continue by entity, skipping visited ones; (c) defer script structural
  changes into commands while an iterator is live.
