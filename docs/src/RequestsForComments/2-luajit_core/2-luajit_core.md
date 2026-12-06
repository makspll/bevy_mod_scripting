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
- the runtime's metamethods on references and native values (`__index`, `__newindex`, operators: A.5, A.6, B.1) are
  Lua functions doing only FFI loads and stores, C calls and Lua calls on their fast path: no C to Rust calls, no
  varargs. Their slow path (`erased_get`, `erased_set`) is a C to Rust call and ends the trace;
- C thunks never touch the `lua_State`, the world or script code: they are opt-in, for world-free functions only (D).
  A thunk that reached the world could run hooks and observers, i.e. script code, inside an FFI call: re-entering the
  `lua_State` from an FFI call crashes LuaJIT (verified, JIT on and off), and a Lua error would unwind over Rust frames;
- a C call compiles only if every argument and the return value is a number, pointer or enum: a struct by value aborts
  the trace ([`lj_crecord.c`](https://github.com/LuaJIT/LuaJIT/blob/v2.1/src/lj_crecord.c#L1179-L1181));
- a cdata whose pointer is passed to a C call is never allocation-sunk
  ([`lj_opt_sink.c`](https://github.com/LuaJIT/LuaJIT/blob/v2.1/src/lj_opt_sink.c#L121-L126)).

### Invariants
| # | invariant | enforced by |
|---|---|---|
| I1 | a cached address is used only while its epochs are current | an epoch check before every typed load and store |
| I2 | no Rust reference is alive while Lua runs | every resolve (in `erased_get`/`erased_set`, `FromScript`, batch fills) claims, reads the address, releases; only the address reaches Lua |
| I3 | scripts never hold a ctype, a raw pointer, or a constructor that skips validation | every ctype scripts' values have only scalar fields (A.2, B.1); scripts construct values through constructor functions, never ctype objects (B.2); batches and ctypes live in upvalues; the script boundary ([Soundness](#soundness)) |
| I4 | Rust never reads an invalid bit pattern | stores only through scalar leaf types, each byte of world memory through exactly one scalar type (B.1); `const` fields for types that could break (B) |
| I5 | a reference to a freed allocation is an error, never UB | generational allocation ids (A.4) |

### Epochs
Two counters decide whether a cached address may be used:
```rust
struct StructuralEpoch(Arc<AtomicU64>);   // one per World, never global; bumped under exclusive access by anything
                                          // that can move or free memory a base points into: archetype moves,
                                          // despawns, column reallocation, resource insert/remove
static NEXT_CONTEXT: AtomicU64;   // starts at 1; 0 means "never resolved"
struct LuaState { context: Arc<AtomicU64>, epoch: Arc<AtomicU64>, ctypes: CtypeTable, .. }   // per state
```
```lua
local STRUCTURAL = ffi.cast("const uint64_t*", C.bms_structural_epoch(world))   -- the state's world; read once
local CONTEXT    = ffi.cast("const uint64_t*", C.bms_context_epoch(state))
local function current(c)   -- cost: 3 loads + 3 compares; hoisted out of loops that make no C call
  return c.address ~= 0 and c.structural == STRUCTURAL[0] and c.context == CONTEXT[0]
end
```
- `structural` covers what the world does to rows. Structural changes a script can cause (`world.spawn`, `despawn`,
  `insert_component` through BMS' world functions) take a global write claim, which is where BMS bumps the counter.
  Rust code reaching the world through `as_unsafe_world_cell` (user bindings, BMS internals) skips that claim and could
  move rows without a bump, so CI runs a mode in which `current` always fails and every access re-resolves.
- One counter for rows and resources (SF2): resource inserts are rare, so the false invalidations they cause in
  component caches don't matter. Assets need no bump: asset references never cache an address (A.6), since
  `Assets::add` needs only `&mut Assets<T>`, a resource write claim BMS can't hook.
- One counter per `World`: with pipelined rendering the render world spawns and despawns every frame, in parallel with
  the main world's scripts. A global counter would invalidate every main-world cache mid-callback and make every query
  loop fail with a spurious SF2 error. A per-world counter is never bumped while that world's scripts run.
- `context` covers everything else Rust might do between two script entries: a reference resolved in one callback is
  re-resolved, and re-claimed, in the next.
- **Every entry into script code is one `EntryFrame`** (callbacks, script top-level code on load and reload, nested
  callbacks from a C to Rust call such as `world.trigger` running a script observer). It owns everything per entry;
  its `Drop` runs on errors and panics too:
  ```rust
  struct EntryFrame<'a> {
      state: &'a LuaState,
      outer_context: Option<u64>,       // Some when nested in another entry of this state
      floating: Vec<AllocationId>,      // slots this entry allocated with count 0 (A.4)
      batches: Vec<BatchBuffer>,        // query batches made in this entry (C)
  }
  impl EntryFrame<'_> {
      fn new(state: &LuaState, world: &World) -> Result<Self, InteropError> {
          // the epoch Lua watches must be the world's: refuses after StructuralEpoch was replaced or the state was
          // moved to another World, where Rust would bump a counter Lua doesn't read
          if !Arc::ptr_eq(&world.resource::<StructuralEpoch>().0, &state.epoch) { return Err(..) }
          let outer_context = state.in_entry().then(|| state.context.load(Relaxed));
          state.context.store(NEXT_CONTEXT.fetch_add(1, Relaxed), Relaxed);
          ..
      }
  }
  impl Drop for EntryFrame<'_> {
      fn drop(&mut self) {
          allocator.free_if_unretained(&self.floating);   // only its own slots, never another entry's
          // nested: the outer callback's references and iterators stay current; outermost: a fresh context, so
          // Lua run outside any entry finds every cache stale
          self.state.context.store(self.outer_context.unwrap_or_else(fresh_context), Relaxed);
      }   // batches drop here
  }
  ```
  - Restoring the outer context is as sound as any other C to Rust call: Rust holds no borrow once it returns, and
    structural changes moved `structural`. Without it, every outer reference would go stale and outer query
    iterators would fail their `context` check (C).
  - A fresh context on the outermost exit: Lua can run outside any entry, e.g. a user's own `mlua` call from a Rust
    system holding `Query<&mut Transform>`. With the last callback's context still set, its cached references would
    pass `current` and store into the borrowed component (reasoned). With a fresh one every cache is stale, the erased
    path finds no world and errors, and so do iterators.
- Context values come from one global counter, never a per-state one. With per-state counters, a `StrongRef` cached in
  state A's callback 5 and pushed into state B during B's callback 5 would pass `current` and skip B's access checks.
- Lua keeps raw pointers to `STRUCTURAL`, `CONTEXT` and `THIS_RUN`, so each lives in its own heap allocation that the
  state co-owns (`Arc<AtomicU64>`), never inline in a struct that can move or be removed. A `LuaState` in a `Vec` of
  contexts moves when the `Vec` grows; `world.remove_resource::<StructuralEpoch>()` frees the resource's storage.
  Either leaves the prelude's pointer dangling (reasoned). Replacing the resource leaves the pointer valid but unwatched:
  `EntryFrame::new` checks `Arc::ptr_eq`.
- In a compiled script loop, LuaJIT hoists the `current` loads out of the loop when the body makes no call. A loop body
  that makes a C call (a C thunk) reloads the epochs every iteration: LuaJIT assumes the call may have written them.
- The converse: Rust that runs while a trace executes without appearing in it as a call must never move rows, free
  slots or bump an epoch, since a hoisted check would miss it. That's `ffi.gc` finalisers (`bms_release_ref`, run by
  the GC at any allocation), mlua userdata `Drop`, and debug hooks.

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
    pub flags: u32,              // read by Lua: TYPED_READ, TYPED_WRITE, granted by the resolve that proved them (A.6)
    pub base: ReflectBase,       // opaque to Lua
    pub path: PathRef,           // opaque to Lua (A.3)
}
#[repr(C)] #[derive(Clone, Copy)]
pub struct AddressCache {
    pub address: usize,          // 0 = empty; the address at the end of the stable prefix (A.3)
    pub changed_tick: usize,     // &mut Tick written on typed stores; set only with TYPED_WRITE
    pub structural: u64,         // epochs when resolved (I1)
    pub context: u64,
}                                // enum guards live in the interned path, not here (A.3)
#[repr(C, u8)] #[derive(Clone, Copy)]
pub enum ReflectBase {
    Component(Entity, ComponentId),
    Resource(ComponentId),
    Owned(AllocationId),                  // was an Arc (A.4)
    Asset(UntypedAssetId, ComponentId),   // was a strong handle; weak now (A.4)
}
```
Scripts see an opaque ctype of `const` scalars; the runtime reads and writes through a private view of the same bytes:
```lua
ffi.cdef[[
typedef struct { uintptr_t address, changed_tick; uint64_t structural, context; } AddressCache;
typedef struct { const uint64_t __b0, __b1, /* ... */ __bW; } ReflectReference;   // public: scalars only, 8-aligned
typedef struct { AddressCache cache; uint32_t type_index, flags; uint8_t identity[N]; } ReflectReferenceView;
]]  -- W, N and every offset are checked against Rust at startup
local VIEW   = ffi.typeof("ReflectReferenceView*")   -- upvalue of the runtime only
local REF_CT = ffi.metatype("ReflectReference", { __index = index, __newindex = newindex })

local v = ffi.cast(VIEW, r)   -- cost: none, a reinterpretation; r stays sunk
```
Why, by what a cdata does before any metamethod runs (all verified):

| public layout | script code | result |
|---|---|---|
| named fields (`AddressCache cache; ...`) | `r.cache.address = 0xdead` | a direct store; the next typed store writes to `0xdead` |
| a `const` array (`const uint64_t __bms[W]`) | `(r.__bms + 1e5)[0]` | pointer arithmetic: an arbitrary read |
| `const` scalars (`__b0 .. __bW`) | `r.__b0`, `r.__b0 = 1` | a number; "attempt to write to constant location" |

- Every other key reaches the metamethods. `r.__b0` and `tostring(r)` reveal addresses: an information leak, not a
  memory hole.
- The view is private because the ctypes are unreachable from scripts (Soundness); its `identity[N]` array is never
  handed out.
- One generic ctype for every reference; its metamethods dispatch on `type_index` (R5).
- Copying a reference is a byte copy, both in Lua (`REF_CT(other)`, as the iterator does with `term.template`) and in
  Rust (`Copy`); a reference built inside a trace is allocation-sunk.

**Rust checks a cdata's ctype before reading it (SF1).** An erased call receives cdata as a bare pointer, so Rust reads
the ctype id LuaJIT keeps in front of every cdata:
```c
typedef struct GCcdata { GCRef nextgc; uint8_t marked, gct; uint16_t ctypeid; } GCcdata;   // LuaJIT internal; payload follows
```
```rust
if lua_type(l, idx) != LUA_TCDATA { return Err(..) }        // lua_topointer of a table points elsewhere
let payload = lua_topointer(l, idx) as *const u8;
let ctype_id = *(payload.sub(CTYPEID_OFFSET) as *const u16); // 6 with GC64 (x86-64, arm64), 2 without
let (type_id, is_const) = state.ctypes.get(ctype_id)?;       // per state: each native ctype and its `const` id
let r = *(payload as *const ReflectReference);               // a copy (Copy), only if type_id is the reference's
```
- The table is per `lua_State`: ctype ids depend on declaration order, and types are imported lazily, so id 102 can be
  `Vec3` in one state and `Quat` in another (reasoned).
- **In every C to Rust call that receives a reference cdata** (`erased_get` and `erased_set` from the metamethods, and
  `FromScript` for arguments of erased functions), Rust copies the reference out of the cdata instead of taking
  `&mut ReflectReference` to its bytes. During such a call Lua can hand Rust the same cdata again, and a `&mut` must
  be the only live reference to its bytes (reasoned):
  ```lua
  r.f = r                    -- __newindex(r, "f", r) → erased_set: the target and the value are the same cdata
  r:apply(setmetatable({}, { __index = function() return r.health end }))
                             -- converting the argument runs __index → erased_get(r) nested inside the outer call
  ```
  The copy is cheap (`ReflectReference` is `Copy`). If the call refreshed the cache, it is written back once, through
  the raw pointer, as the call's last step, so later accesses in Lua start from the new address:
  ```rust
  let mut r = *(payload as *const ReflectReference);          // copy out: these bytes belong to this call
  let out = erased_get(&mut r, key)?;                          // may refresh r.cache; nested calls copy out their own
  write_cache(payload as *mut ReflectReference, r.cache);      // the only write into a cdata
  ```
  If a nested call already wrote a newer cache, the outer write-back can replace it with an older one. That's safe:
  the cache carries its epochs, so an outdated one fails `current` and re-resolves.
A `const` copy (B.1) has its own ctype id (verified: 102 vs 111), so Rust refuses it as a `&mut` argument: the write
would land in a throwaway copy.
- At startup a probe cdata's id is compared with `tonumber(ffi.typeof(probe))`; a mismatch refuses to start, so a LuaJIT
  upgrade that moves the field fails loudly. Verified at −6 for plain, 16-aligned and array cdata.
- It can't be forged: the header is outside every payload, and scripts can't write outside a payload or name a ctype.
- Cost: one load inside a call that costs ~1 µs. C thunks don't need it: LuaJIT checks their pointer arguments'
  ctypes, though not `nil`, which becomes NULL (D.2 guards).

Without it, script bugs become memory errors:
```lua
t:looking_at(enemy_pos, Vec2(0, 1))   -- up: Vec3 expected; Rust reads 12 bytes from an 8-byte cdata
world.despawn(pos)                    -- Entity expected; 8 bytes of floats read as an Entity: some other entity dies
spawn_at(t.translation)               -- Vec3 expected; the reference's cache bits read as floats
world.send_event(Damage { amount = v })   -- untyped ScriptValue: only the ctype id says what v is
```

### A.3 Paths
A cached address is valid only through steps whose offset depends on the type alone:

| step | cached? | why |
|---|---|---|
| struct field, tuple field, fixed array element | yes: `address + offset` | the offset is fixed per type |
| enum payload, enum has an overlay | yes; each access checks the path's guards | the variant can change without an epoch moving |
| enum payload without an overlay, `Vec`/map entry, `Box`, `Arc` | no | the buffer, variant or pointee can change |

The cache holds the address at the end of the **stable prefix**; the rest of the path is walked through reflection on
each access.
```lua
local p = t.translation   -- stable step: p.cache.address = t.cache.address + 0, no call
local c = inv.items[3]    -- unstable step: c.cache.address = &inv.items (the prefix); [3] is walked on each access
local q = target.Point    -- guarded step: q.cache.address = &target + payload offset; the path holds [tag == Point]
q.x = 1                   -- loads the tag: Point → store, otherwise an error (as today)
```
Payload offsets are fixed per variant, so the cache goes all the way to the leaf. The guards are part of the interned
static path, from the same `FlatField::guards` as values (B), so any number of nested enums is cached
(`Option<Option<Vec3>>`: two guards, two tag compares per access).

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
struct Slot { generation: u32, strong: AtomicU32, claims: SharedClaims, value: Option<Box<dyn PartialReflect>> }
```
A slot whose count reaches 0 is freed; its generation then bumps, so every copy of the old id becomes an error (I5).
Three kinds of holder take a count:

| holder | retains | releases |
|---|---|---|
| a Lua cdata with an `Owned` base or a `Dynamic` path | when pushed: a C call | its `ffi.gc` finaliser |
| `ScriptValue::Reference(StrongRef)` | `Clone` | `Drop` |
| nobody yet (just allocated) | — | the `EntryFrame` that allocated it, when it drops, if still unretained (R4, §0) |

```lua
local v = Thing.new()       -- Rust allocates (count 0) → pushed, retained → 1
local w = v.inner           -- derived reference, same slot → 2 (R7)
v = nil; collectgarbage()   -- release queued; applied later → 1: w keeps the value alive
w = nil; collectgarbage()   -- release queued; applied later → 0: freed, generation + 1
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
- A floating slot belongs to the `EntryFrame` that allocated it, which frees it on drop only if nothing retained it.
  No entry frees another's: a global sweep at "the end of the outermost callback" freed slots of entries still running
  on another thread (parallel script systems) or in another state nested inside an erased call, while Rust held their
  `get_ptr` (reasoned). `born`, `sweep_mark` and the sweep are gone.
- A release only pushes the id onto a lock-free queue; the queue is drained (decrements, frees at 0) at any point where
  Rust holds `&mut ReflectAllocator` outside Lua, e.g. when an `EntryFrame` drops. A count reaching 0 only ever frees a
  retained slot, whose holders are gone, never a floating one. A release
  never touches `slots`: the GC runs finalisers inside any Lua allocation, including while Rust holds
  `&mut ReflectAllocator` mid C to Rust call, and a `StrongRef` can drop on another thread while `slots` reallocates.
  `retain` (called by `push_counted` and `StrongRef::clone`) takes the allocator's read lock and is never called from a
  finaliser.
- When `erased_set` or an erased function replaces a whole owned value, Rust writes it into the existing `Box`
  (`try_apply`), never a new one: references derived from it (`v.inner`) cache addresses inside that `Box`, and a new
  `Box` would leave them pointing at freed memory while their epochs still look current.

**Native values aren't allocations (R1).** `Vec3(1, 2, 3)` is a by-value cdata owned by the Lua GC: no slot, no
count, sunk inside traces. When Rust needs one:
- a C thunk reads it directly (D);
- an erased call copies it into a floating slot, writes it back for `&mut`, and its `EntryFrame` frees the slot.

The Lua C API can't create cdata. Rust pushes references through `push_ref`, a prelude closure it holds as a registry
reference (never script-reachable, SF3) that builds `REF_CT` from bytes. An erased function that returns a native value
instead gets an **output slot** from its generated wrapper:
```lua
-- before: Rust allocated a slot and returned a reference to it
-- after:
local function spawn_point(name)        -- spawn_point(name: String) -> Vec3, erased
  local out = Vec3()                    -- cost: a GC allocation (out escapes into the call)
  rust_fn(out, name)                    -- C to Rust call; Rust writes through lua_topointer(l, 1)
  return out
end
```
- One output slot per native value in the return; numbers and strings are pushed as usual, references by `push_ref`.
- `rust_fn` is only reachable through the wrapper's upvalue: a script passing a string would make Rust write into it.
- Return types known only at runtime (a reflected function returning a `ScriptValue` that turns out native) have no
  generated slot: Rust writes them into a per-state `RET` buffer and the wrapper `ffi.copy`s them out. The erased
  function writes `RET` as its last step, after its body: the body can run script code (an observer) that makes its own
  erased calls, which use the same `RET`.
- A startup check reads a known `Vec3` through `lua_topointer`; LuaJIT 2.0 returned the object header instead.

### A.5 Reads
Each field picks its tier on the same reference:
```lua
-- runtime code uses only locals captured in the prelude (Soundness): cast, istype, band, error
mt.__index = function(r, k)
  if not istype(REF_CT, r) then error("not a reference") end   -- folds away in traces
  local v = cast(VIEW, r)
  local field = FIELDS[v.type_index][k]     -- { offset, ptr_ct, reference, guards }; folds when k is a constant;
                                            -- built from flat_fields: each path prefix ("x_axis") is a `reference` entry;
                                            -- every type_index has a table, empty for non-native types
  if field ~= nil and band(v.flags, TYPED_READ) ~= 0 and current(v.cache) then   -- assets have no TYPED_READ
    check_guards(v, field)                  -- per guard: 1 load + 1 compare; wrong variant is an error
    if field.reference then                 -- a native struct field: a child reference (A.6)
      return child(r, field)                -- cost: none once sunk; through push_counted if the parent is counted (R7);
                                            -- copies base, flags (TYPED_READ, TYPED_WRITE) and the parent's guards
    end
    return cast(field.ptr_ct, v.cache.address + field.offset)[0]   -- cost: 1 load
  end
  return erased_get(r, k)                   -- C to Rust call; refreshes the cache in place
end
```
```rust
fn erased_get(r: &mut ReflectReference /* a copy out of the cdata (A.2) */, key: ScriptValue) -> Result<ScriptValue, InteropError> {
    // claim as today; start from r.cache.address if current, else resolve fully and refresh r.cache;
    // walk the rest of the path; into_script_erased
}
```
A stale reference never fails: it re-resolves and continues. Caches are filled lazily, on first access (R6); C thunks,
query rows and callback arguments arrive filled because Rust resolved them anyway.

### A.6 Writes: write-through (D2)
> **Reading through a reference gives a reference. Reading through a value gives a `const` copy. Leaf scalars are
> numbers.** Mutable values come only from constructors, arithmetic and explicit copies.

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
  if not istype(REF_CT, r) then error("not a reference") end
  local v = cast(VIEW, r)
  local field = FIELDS[v.type_index][k]
  if field ~= nil and istype(REF_CT, x) then                        -- other.translation = t.translation: the source's
    x = value_of(x, field)                                          -- type_index and guards must match; loads its value,
  end                                                               -- or reads it erased (a C to Rust call) if stale.
                                                                    -- First, so no Rust runs between `current` and the store
  if field == nil or band(v.flags, TYPED_WRITE) == 0 or not current(v.cache) then
    return erased_set(r, k, x)                                      -- C to Rust call: claims, checks, refreshes
  end
  check_guards(v, field)
  field.store(v.cache.address + field.offset, x)                    -- generated from flat_fields, leaf by leaf (B.1)
  cast(TICK_PTR, v.cache.changed_tick)[0] = THIS_RUN[0]             -- cost: 1 store; keeps Changed<T> working
end
```
Why a typed store is sound:
- **Stale addresses (I1):** `current` runs before every store; a stale cache goes through `erased_set`.
- **Claims:** only a resolve that took the claim fills a cache, and the cache dies with the callback (`context`).
  Rust code that borrows the value and calls back into Lua bumps `context`, so the reference re-resolves and re-claims,
  and fails if the access conflicts.
- **Aliasing (I2):** a typed store happens in Lua, and Rust borrows world memory only inside C calls and C to Rust
  calls, while Lua is suspended, so the store never overlaps a Rust borrow.
- **Typed access is granted, never revoked.** A reference gets `TYPED_READ` / `TYPED_WRITE` only from the resolve
  that proved them; everything else goes erased, where Rust checks as today:

  | base | `TYPED_READ` | `TYPED_WRITE` |
  |---|---|---|
  | component, resource, resolved with a write claim | yes | yes, unless the component is immutable |
  | component, resource, read claim (`query(&T)`, a system without write access) | yes | no |
  | owned value | yes | no: two parallel script systems can hold the same `StrongRef` and the scheduler doesn't know about slots, so unclaimed typed stores would race (reasoned) |
  | asset | no | no: `Assets::add` reallocates storage behind a resource write claim BMS can't hook, and typed stores would skip `AssetEvent::Modified` |

  Immutable components (`ChildOf`) never get `TYPED_WRITE`, as `reflect_mut` refuses them today. Without a grant, a
  new kind of base is erased by default instead of typed by mistake.
- **Bit validity (I4):** every store is generated leaf by leaf from `flat_fields`, so each byte of world memory is
  accessed from Lua through exactly one scalar type (B.1). Fields that could break validity are `const` (B): their
  stores require `istype(field.ct, x)`, a value only a validating constructor makes.
- **Change ticks:** every typed store writes `changed_tick`, which only `TYPED_WRITE` references have. Open: whether Bevy's column summary tick also needs it.

`get_component(e, T).x = new(V).x`, by type of `x`:

| `x` | right-hand side | left-hand side |
|---|---|---|
| `f32` | 1 load → a Lua number | 1 store + tick |
| `Vec3` (native) | a reference to the field | 3 leaf stores + tick |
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
| 1. return value | an erased function, through `push_ref` | empty, filled on first access |
| 2. namespace global | the `NamespaceValue` maker | empty; stale again every callback (one refresh per callback) |
| 3. walking | `push_path` from the parent | parent + offset, or the parent's prefix |
| 4. callback arguments | Rust, which just resolved them | filled |
| Lua → Rust | `FromScript` | whatever Lua holds; Rust skips the world lookup when it's current, never the claim |

The claim is still taken: Lua's cache outlives the claim its resolve took (I2), and `f(&mut t.translation,
&t.translation)` would otherwise hand Rust two aliasing references. `FromScript` copies the reference out of the cdata
and writes a refreshed cache back once at the end (A.2).

`bms.world` is a `ScriptValue::Type`, not a reference.

### A.8 Deferred
- **R8:** carry native arguments of erased calls as bytes in a `ScriptValue::Plain` variant instead of floating slots.
  Waits for a microbench (`insert_component` with a native value) showing the slot matters.
- **R9:** superseded: the ctype id read (SF1, A.2) is needed for soundness, with or without R8.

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

### B.1 Scalar-only ctypes
Two cdata behaviours run before any metamethod and can't be turned off, so the ctype scripts see has neither:
```lua
(m.data + 8)[0] = 1         -- an array field: pointer arithmetic, a write past the struct
local a = Pair().a          -- a nested struct field: a `struct V3 &` into the parent, which doesn't keep it alive
collectgarbage(); a.x = 5   -- writes freed memory (verified: reads back other objects' values)
```
The ffi crate describes each overlay as its scalar leaves (L3), and the LuaJIT crate declares the public ctype from them:
```rust
pub struct FlatField {
    pub path: &'static str,        // "x_axis.x", "Some.0.x"
    pub offset: usize,             // from offset_of!
    pub c_type: CDecl,             // a C scalar
    pub read_only: bool,           // C_READ_ONLY of the leaf or an enclosing overlay: declared `const`
    pub guards: &'static [Guard],  // enum leaves: the tags (or niche patterns) that must match, outermost first
}
pub struct Guard { pub offset: usize, pub variant: &'static layout::VariantBytes }   // from VARIANTS
// on FfiField; a runtime fn like `deps`, called once at startup
fn flat_fields(prefix: &str, base: usize, out: &mut Vec<FlatField>);
```
| type | public ctype | field access |
|---|---|---|
| `Vec3`, `Quat`, `Dir3` (scalar fields) | unchanged: `{ float x, y, z; }` (`const float` for `Dir3`) | built in: 1 load or store |
| `Mat3`, `Affine3A`, `Transform` (nested) | flattened: `{ float x_axis_x, ..., z_axis_z; }` | `__index`: `m.x_axis` builds a copy |
| enum overlays (`Option<Vec3>`) | `const` scalars over the whole layout | `__index`/`__newindex` check the leaf's guards |
| types with `[T; N]` fields | flattened: `data_0 .. data_N` | `m.data` builds a `const` copy of a scalar-only `{ _0 .. _N }` ctype whose `__index` maps `[i]` through a name table (`NAMES[i]`: nil for any other key, an error); never an array cdata, which allows pointer arithmetic even when `const`, nor `cast(ptr, a)[i]`, which reads `a[1e5]` (verified) |

```lua
local CONST_VEC3 = ffi.typeof("const Vec3")    -- same struct and metatable; stores through it are errors
mt.__index = function(m, k)                     -- k is constant at each call site: the branch folds
  if k == "x_axis" then return CONST_VEC3(m.x_axis_x, m.x_axis_y, m.x_axis_z) end   -- sunk
  ...
end
local s = m.x_axis.x + m.y_axis.y               -- 2 loads; measured 2.3 ns/iter with a Mat3 built per iteration
m.x_axis.x = 5                                  -- error: "attempt to write to constant location"
m.x_axis = Vec3(5, 0, 0)                        -- __newindex: 3 leaf stores
local c = Vec3(m.x_axis); c.x = 5               -- an explicit mutable copy
```
- **Nested reads of values are `const` copies (L4).** A mutable copy would silently drop `m.x_axis.x = 5`. Write-through
  views would need a Lua table holding the parent, and LuaJIT never sinks a value stored into anything
  ([`lj_opt_sink.c`](https://github.com/LuaJIT/LuaJIT/blob/v2.1/src/lj_opt_sink.c#L98-L100)): measured 35 ns vs
  0.9 ns per nested read when the parent is made in the loop. References are unaffected: `t.translation.x = 5` writes
  through.
- The `const` copy keeps the metatable: methods, arithmetic and `ffi.istype(Vec3, c)` work (verified).
- Without `__eq`, `==` on struct cdata compares addresses: two copies of one `Entity` are unequal (verified), so
  `if e == target` silently fails. Every native metatype gets an `__eq` generated from `flat_fields` (Rust's
  `PartialEq` where it differs, e.g. floats). Table keys stay by identity, as with today's userdata. The `__eq` returns
  false for any operand that isn't the same type: LuaJIT calls it for `v == nil` too, and a naive one raises
  (verified).
- Enum leaves of different variants overlap, which a C struct can't express; the guard table can. A payload store
  requires the tag to match; the variant changes only by storing a whole value built by a constructor.
- **Every store into world memory is leaf by leaf (L5).** The generator emits one `store` per field from `flat_fields`,
  each leaf through its own scalar type; there's no struct copy and no copy through a mutable view:
  ```lua
  FIELDS[TRANSFORM].translation.store = function(at, x)   -- generated; x: a Vec3 value or const copy
    x = check(VEC3_CT, x)                                  -- shared guard (D.2)
    cast(F32P, at + 0)[0] = x.x; cast(F32P, at + 4)[0] = x.y; cast(F32P, at + 8)[0] = x.z
  end
  FIELDS[TARGET].shape.store = function(at, x)            -- enum: tag, then the new variant's leaves
    x = check(SHAPE_CT, x)
    local tag = x.__tag                                    -- via the guard table's tag leaf
    cast(U8P, at + 0)[0] = tag
    if tag == SHAPE_A then cast(F32P, at + 4)[0] = x.A_0 else cast(U8P, at + 4)[0] = x.B_0 end
  end
  ```
  LuaJIT forwards loads across stores of a different IR type through a different base. When a whole-value store typed
  the tag bytes as `uint32_t` and the guard loaded them as `uint8_t`, `b.shape = B(..)` followed by `a.shape.A[0] = 1.1`
  (two references to one component) used a stale guard: 100 payload stores under the wrong variant with the JIT, 0
  in the interpreter (verified). With one scalar type per byte, every load and store of a byte has the same IR type,
  so forwarding sees each store.
- `const` fields (`Dir3`, niches) are written by the same generated store, which casts to the mutable leaf type; the
  `istype` check in `check` is what limits it to values from validating constructors.

### B.2 What scripts may do
What scripts may do follows from `FfiField`, with no extra marker trait (L1):

| `FfiField` | example | stores from Lua | constructed by scripts through |
|---|---|---|---|
| `NICHE_FREE`, not `C_READ_ONLY` | `f32`, `Vec3`, `Quat` | yes | the generated `Vec3.new(1, 2, 3)` (LAD), or the `Vec3(1, 2, 3)` shorthand |
| `C_READ_ONLY` | `NonZeroU32`, `Dir3` (`#[read_only]`) | no: the fields are `const` | a Rust constructor (C thunk) or a validating native constructor |
| has niches | `bool`, `Entity` | `bool` only: LuaJIT stores 0 or 1; niche fields (`NonZero`, `Entity`'s row) are `const` | a Rust constructor |
| enum overlay (`#[tag]`, `#[untagged]`) | `Option<Vec3>` | payload only, with the matching guards (B.1) | a Rust constructor |

Scripts never hold a ctype object (L6). The constructor is the LAD-declared `Vec3.new`, generated with the ctype as an
upvalue; `__call` on the type table is a shorthand the RFC's samples use, not part of the LAD:
```lua
-- generated per NICHE_FREE type; VEC3_CT stays an upvalue
methods.new = function(x, y, z) return VEC3_CT(x or 0, y or 0, z or 0) end       -- typed and documented in the LAD
ns.Vec3 = setmetatable(methods, { __call = function(_, ...) return methods.new(...) end })   -- shorthand
local v = Vec3.new(1, 2, 3)   -- same speed as the raw ctype (measured, 0 bytes/iter):
local w = Vec3(1, 2, 3)       -- Vec3.new 2.11–2.16, __call 2.11–2.12, raw ctype 2.07–2.10 ns/iter
```
A held ctype object passes `istype(Vec3, Vec3)` (`ffi.typeof(ct)` is `ct`), casts to a pointer equal to its ctype id,
and builds `Vec3(Vec3)` with `x = 102` (verified); the only check that rejects it, `rawequal`, stops the trace. With no
ctype objects in script hands, `check` (D.2) needs no such case.
```lua
d.x = 5                             -- Dir3: LuaJIT error "attempt to write to constant location"
local d = Dir3C(0, 0, 5)            -- not exposed: const blocks stores, not initialisation (a non-unit Dir3)
local n = ffi.new("NonZeroU32C")    -- not exposed: zero-filled, an invalid value
```
- Generated wrappers (A.4 output slots, D.2) still initialise any overlay from bytes Rust wrote, which are valid.
- `Dir3`'s unit length is a library invariant (`Dir3::new_unchecked` is safe): breaking it is a bug, not UB.
  `const` is what protects validity invariants (`NonZero`, `Entity`'s row).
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
#[repr(C)] struct Batch {
    structural: u64, context: u64,       // epochs when filled
    len: u32, entities: *const Entity, rows: *const u32 /* null: dense */, terms: [TermSlot; 0],
}
#[repr(C)] struct TermSlot {
    column: *mut u8,                     // table storage: indexed by the table row; null: absent or sparse
    changed: *mut Tick, added: *mut Tick,
    addresses: *const *mut u8,           // sparse-set storage: one address per batch row (null entry: absent)
    changed_at: *const *mut Tick,        // sparse-set storage: one tick pointer per batch row
    template: ReflectReference,          // base, type_index and flags (TYPED_WRITE only for &mut T), prepared by Rust
}
```
```lua
local function make_iter(batch)                            -- the batch is an upvalue scripts can't reach (I3)
  local row = -1                                            -- position in an upvalue: arguments are ignored, since
  local structural, context = batch.structural, batch.context   -- copied while the buffer is known to be alive
  return function()                                         -- a script can call the iterator directly
    if CONTEXT[0] ~= context then                           -- first: after its callback the buffer may be freed, so
      error("query iterator used outside the callback that created it")   -- nothing in it may be read
    end
    if STRUCTURAL[0] ~= structural then                     -- SF2; 1 load + 1 compare, hoisted if the body makes no C call
      error("structural change during query iteration: use commands")
    end
    row = row + 1
    if row >= batch.len then return nil end                 -- (moving to the next batch omitted)
    local t = batch.rows == nil and row or batch.rows[row]  -- table row: archetype batches index through `rows`
    -- per term (sparse is a constant per term: the branch folds):
    local at, tick
    if term.addresses ~= nil then                           -- sparse-set storage: its own dense array and index,
      at, tick = term.addresses[row], term.changed_at[row]  -- so Rust fills per-row addresses (never t * SIZE)
    elseif term.column ~= nil then
      at, tick = term.column + t * SIZE, term.changed + t   -- column is uint8_t*: bytes; changed is Tick*: elements
    end
    if at == nil then return ENTITY_CT(batch.entities[row]), nil end   -- absent Option<&T>: NULL + t * SIZE is a
                                                            -- non-zero address that would pass `current` (verified)
    local r = REF_CT(term.template)                         -- copy: sunk
    local v = cast(VIEW, r)
    v.cache.address      = cast(UPTR, at)
    v.cache.changed_tick = cast(UPTR, tick)
    v.cache.structural   = structural                       -- the batch's epoch, never STRUCTURAL[0]
    v.cache.context      = context                          -- likewise; unset, every row would go erased
    local e = ENTITY_CT(batch.entities[row])                -- a copy: indexing a pointer gives `Entity &` into the
                                                            -- buffer, which a script could keep past its free (verified)
    patch_entity(v, e)                                      -- one store at a startup-checked offset in `identity`
    return e, r --[[, ...]]
  end
end
```
A structural change in the loop body (`world.spawn`, `world.despawn`, and with one counter also `insert_resource`) can reallocate the columns and the entity list the batch points into. The iterator errors on the
next row rather than read them, which is cheaper than snapshotting entities to continue, and mirrors Bevy: a `Query`
can't spawn either. Stamping the batch's epoch makes references from earlier rows stale, so they re-resolve.
- Each iterator owns its batch buffer, so a query nested in another query's body doesn't overwrite the outer batch.
  Buffers belong to the `EntryFrame` that made them and drop with it (a nested entry frees only its own); an iterator
  stored in a global or a coroutine and resumed later hits the `context` check instead of reading them.
- One C call per table (dense) or per archetype (any filter or sparse-set term; `rows` indexes the table).
- Sparse-set components live in their own dense array with their own index, so the table row would read or write
  another entity's value or run past the array (reasoned). Rust fills `addresses` and `changed_at` per row for them.
- `Changed`/`Added` compare `changed[t]` with the system's last run in Lua, with `u32` wrapping.
- LuaJIT won't store a pointer into a `uintptr_t` field ("cannot convert 'unsigned char *' to 'uint64_t'", verified),
  hence `cast(UPTR, ...)`. Pointer arithmetic scales by the pointee: `term.changed + t * TICK_SIZE` on a `Tick*` would
  point `TICK_SIZE` times too far, and the tick store would land outside the column.
- Scripts only get the iterator: handing them columns would allow unguarded out-of-bounds access (C1).
- Iterating `Children` (`for child in children(e)`) and the events a callback reads (`for ev in events(Damaged)`) use
  the same batch buffers and iterator checks internally.

---

## D. C thunks

A C thunk is generated only for functions marked `thunk`, whose arguments and return value are native types and which
touch no world (D5). Its prototype is typed, generated from each argument's `CType` (D1). The runtime's own C functions
(retain and release, epochs, batch fill) stay internal; a public C API is added only where it simplifies the code or
moves logic into core (D3).
```rust
#[script_bindings(thunk)]        // asserts: no world access at all; checked by the macro (no world parameter)
fn length(a: Vec3) -> f32 { a.length() }
```
- World-free is what keeps script code out of FFI calls. Generated for every all-native signature, `world.despawn(e)`
  would qualify, and despawn runs hooks and observers, i.e. script callbacks: they would re-enter the `lua_State` from
  inside an FFI call (possibly on a trace), reuse `SCRATCH`, and let a Lua error unwind over Rust frames. Calling
  `lua_pcall` on the same state from an FFI call segfaults, JIT on and off (verified).
- A thunk gets no `lua_State` and needs no world or context, so there's no thread-local.
- `get_component` and other world functions stay erased (U2).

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
  a = check(VEC3_CT, a)                -- D4: nil would reach the C call as NULL (verified: a segfault)
  local out = Vec3()                   -- cost: a GC allocation (its pointer escapes)
  C.bms_vec3_scale(a, s, out)          -- cost: ~20 ns; a sunk `a` is materialised to pass its pointer
  return out
end
```
- Struct arguments are a reference's cached address or a by-value cdata's own address. A reference is passed only when
  `current` holds, its guards match and it has `TYPED_READ` (`TYPED_WRITE` for `&mut`), otherwise the call goes
  erased; for `&mut` the wrapper writes its `changed_tick`.
- A thunk takes at most one `&mut` parameter. The wrapper passes every other reference argument as a by-value copy, so
  in `a:add_assign(a)` the `&mut self` points into the world and the `&` operand points at a copy: the thunk never gets
  a `&` and a `&mut` to the same bytes.
- On a status other than `C_DONE` the wrapper raises before returning `out`, so a half-written or zeroed `out` (an
  invalid `Dir3`) never reaches a script.
- Every `extern "C"` function Lua calls (thunks, `bms_retain_ref`, `bms_release_ref` as a finaliser, epoch getters)
  catches panics: unwinding into LuaJIT is UB. Erased calls are mlua callbacks, which already turn a panic into a Lua
  error; when that error ends the entry, the unwinding Rust code that started it drops its `EntryFrame` (§0) as usual.
- A `const` copy (B.1) is refused as a `&mut` argument: LuaJIT passes a `const V3` cdata to a `V3*` parameter without
  complaint (verified), and the write would be lost.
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
- Reusing `SCRATCH` is safe: a C thunk touches no world, so it never runs Lua code, and nothing re-enters the wrapper
  before the copy.
- Flattening is generated from `flat_fields` (B.1). Passed by pointer instead: `&mut` arguments, references (an address
  into the world, not an allocation), enum overlays, and types with more fields than a C call takes.
- Flattened arguments are duck-typed (a `Quat` has `x, y, z` too), so every wrapper, D.1 included, guards its
  arguments with one shared helper (D4). The guard folds away in traces: measured 2.80 vs 2.84 ns/iter.
  ```lua
  local function check(ct, a)   -- a value of ct (const or not), or a reference whose target is ct's type
    if istype(ct, a) then return a end           -- false for nil, which a C call would turn into NULL (verified)
    if istype(REF_CT, a) and cast(VIEW, a).type_index == INDEX_OF[ct] then return a end
    error("bad argument")
  end
  ```
  Never `a ~= nil`: with an `__eq` metamethod (B.1), comparing cdata with `nil` calls `__eq(a, nil)` (verified).
- `istype(Vec3, Vec3)` is also true for the ctype object itself, and no `istype` can tell them apart; scripts never
  hold one (L6, B.2), so `check` doesn't need to.
- Scalar results (`length() -> f32`) are returned directly.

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
    thunked: Option<CThunk>,                     // D: opt-in; every argument native, no world access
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
- A body follows the JIT rule and touches only native fields. It gets the raw ctypes through its prologue, but calls
  one directly only for `NICHE_FREE` types, where every bit pattern is valid; `Dir3`, niche and enum values it builds
  through a validating constructor (B.2). It never creates references. Its arguments get the same guards as C thunk wrappers (D4).
- Bodies are written by hand (E4) and covered by script tests against known results, with no separate drift check (E3).
  `+ - * /` and `sqrt` match f32 exactly when computed in double and rounded on store; fused and transcendental
  operations may not, so their tests matter most.
- Built early (E1): it's small and removes the call from the hottest maths.
- Bodies are trusted code with access to the raw ctypes. `set_native` is a Rust API only, never a reflected function
  scripts can call.
- Bodies read no globals: the runtime loads each file with an empty environment and a generated prologue, so every name
  is a chunk local, i.e. an upvalue of the bodies. Scripts reach the bodies (`Vec3.length` is one); with an environment
  holding the raw ctypes, `getfenv(Vec3.length)` would hand out a zero-filled `NonZeroU32C()`, and `setfenv` would swap
  `Vec3` or `math.sqrt` under a validating constructor (both verified while `getfenv` was reachable; it isn't
  allowlisted now, SF3, so this is the second line of defence).
  ```lua
  -- what the runtime loads for natives/vec3.lua (raw_load: text mode, empty env)
  local Vec3, Dir3C, sqrt, band = ...      -- the ctypes and captured functions the file declares it needs
  return { add = function(a, b) return Vec3(a.x + b.x, a.y + b.y, a.z + b.z) end }
  ```
- The runtime loads bodies with the `raw_load` it captured, never the global `load`: types are imported lazily, after
  scripts ran, and a script that replaced `load` received the raw ctypes the runtime passes to the chunk (verified: a
  zero `NonZeroU32C`).

---

## Soundness
Scripts are untrusted: no Lua a script can write may cause UB. Trusted: Rust, the runtime's Lua (metatables,
wrappers, iterators), native bodies (E).

### Script boundary (SF3)
Everything in this RFC assumes scripts can't reach the FFI or inspect closures. The host and scripts use different
global tables: the runtime prelude runs against the real `_G`, captures what it needs into upvalues, and then BMS
swaps the state's global table for an **allowlisted script environment**, one per context:
```rust
let runtime: Table = lua.load(PRELUDE).call(())?;   // real _G: `local ffi = require("ffi")`, closures over it
let make_type: Function = runtime.get("make_type")?; // entry points kept as registry references, never globals
lua.set_globals(script_env)?;                       // mlua: lua_replace(L, LUA_GLOBALSINDEX)
```
```lua
-- built by the prelude; one table per context, so a shared context still shares its globals
local env = {
  _VERSION = _VERSION, assert = assert, error = error, ipairs = ipairs, next = next, pairs = pairs,
  pcall = pcall, xpcall = xpcall, print = print, select = select, tonumber = tonumber, tostring = tostring,
  type = type, unpack = unpack, getmetatable = getmetatable, setmetatable = setmetatable,
  rawget = rawget, rawset = rawset, rawequal = rawequal,
  math = copy(math), string = copy(string), table = copy(table), bit = copy(bit),
  coroutine = limited_coroutine,    -- copy whose resume/wrap refuse past a nesting limit: nested coroutine.wrap
                                    -- overflows the C stack (verified: a segfault; with the limit, an error)
  os = { time = os.time, clock = os.clock, date = checked_date, difftime = os.difftime },
  load       = function(c, n, _, e) return raw_load(c, n, "t", e or env) end,   -- text only; default env: env
  loadstring = function(s, n) return raw_load(s, n, "t", env) end,
  require    = script_require,      -- script roots only, own cache; never the registry's package.loaded
  import_namespace = .., export_namespace = .., register_callback = ..,   -- BMS' globals (Rust functions)
}
env._G = env
getmetatable("").__metatable = false   -- its __index is the host's string table
```
- **Anything not listed doesn't exist for scripts**: `ffi`, `jit`, `debug`, `io`, `package`, `dofile`, `loadfile`,
  `getfenv`, `setfenv`, `newproxy`, `collectgarbage`, `module`, the rest of `os`. A stripped list had to name every
  dangerous global, and twelve review findings were entries it missed (`package.preload`, `jit.attach`, `newproxy`,
  `io` through `/proc/self/mem`, bytecode through `require`, ...). The same allowlist suits other runtimes later (SF4).
- **Initializers and callbacks are unchanged.** `lua.globals()` reads `LUA_GLOBALSINDEX`, now the script environment:
  `globals().set("my_api", ..)` in a context initializer and `globals().raw_get("on_update")` in `lua_handler` both
  use it. Initializers run after the swap.
- **Routes from a script environment to the host table**, each tested with only the allowlist above:

  | route | reaches | closed by |
  |---|---|---|
  | `load(src)` with no env | the current global table | the swap; the wrapper defaults to `env` anyway |
  | a new coroutine | inherits the current global table | the swap |
  | `getfenv(0)`, `getfenv(runtime_fn)` | the current global table; the host `_G` for prelude closures | not allowlisted |
  | the real `require` | `package.loaded.ffi` in the registry | `script_require` |
  | `getmetatable("")` | the host's `string` table, as `__index` | `__metatable = false` |
  | `debug.getupvalue`, `debug.getregistry` | the runtime's upvalues; the registry with `make_type` | not allowlisted |
  | `jit.util.tracek`, `jit.attach` | trace constants (a raw ctype); the runtime's metamethods | not allowlisted |
- **Module tables are plain copies per context.** Patching `math.sqrt` affects that context's scripts only, as any
  shared global does; the runtime holds its own captured functions. No read-only proxies, no wrapped `rawset`.
- **Every C library function in the allowlist must find the globals it uses in `env`**: LuaJIT's `print` looks up
  `tostring` through the current global table (verified: "attempt to call a nil value" without it).
- **Allowlisted C functions must not pass script strings to libc unchecked.** LuaJIT's `os.date` hands its format
  straight to `strftime` (`lib_os.c`, `os_date`); an invalid conversion specifier is undefined behaviour in C, and the
  MSVC runtime aborts the process on one. Lua 5.2 added a check for exactly this. `checked_date` allows only the C89
  specifiers (`%a %A %b %B %c %d %H %I %j %m %M %p %S %U %w %W %x %X %y %Y %Z %%`) before calling `os.date`
  (reasoned from the source). The rest raise on bad input (verified): `string.format` (`%n`, `%5$s`, `%999999d`,
  `%ls`), `tonumber` bases, `unpack` of 10⁹ values.
- Binary chunks: LuaJIT doesn't verify bytecode, and crafted bytecode reads and writes memory, so `load` is text mode
  and `script_require` reads source only. `string.dump` stays: its output can't be loaded.
- **Never into `env` or a namespace table:** `make_type`, the prelude's runtime table, or anything that calls them with
  script-chosen arguments. `make_type(idx, src)` runs `src` with the raw ctypes as arguments.
- **The runtime never hands a privileged value to script code**: no `return C`, no ctype in an error's arguments, no
  `callback(VIEW)`. Upvalues are reachable only through `debug` and `jit`, so this is the remaining way to leak them.
- **Runtime Lua reads only upvalues.** Prelude closures keep the host `_G` as their environment, which scripts can't
  reach, but runtime chunks loaded after the swap (native bodies, E) would get `env`. Native bodies get an empty
  environment and their names as chunk arguments.
- mlua's safe mode refuses to load `ffi`, so BMS creates the state with `Lua::unsafe_new_with(StdLib::ALL_SAFE |
  StdLib::FFI)` and disables C modules (`package.loadlib`, the C searchers) in the host table.
- mlua's `Lua::new()`, used today, already loads `jit` and accepts binary chunks (`load(string.dump(f))` verified):
  both are holes in BMS today, independent of this RFC.
- What a script can still hold doesn't lead to a ctype: `getmetatable(cdata)` returns the string `"ffi"`, and a cdata
  has no constructor field.
- **Script-callable runtime functions trust none of their arguments.** Wrappers, iterators and native bodies are
  ordinary functions a script can call with anything. An iterator that took its row from the generic `for` control
  variable read `column[-1e6]` when called as `iter(nil, -1e6)` (verified: a segfault); iterators keep their position
  in an upvalue and bounds-check it (C).
- Defence in depth: every runtime function that casts its argument to a view starts with `ffi.istype` on it. Scripts
  can't reach the metamethods today, but when `jit` was reachable, a script got them from `jit.attach`: it got the reference `__index` and called it with `0x10`: `ffi.cast(VIEW, 0x10)` read address
  0x10 (verified: a segfault). The guard folds away in traces, where the ctype is known.
- **Erased calls convert every argument before claiming.** Converting a script table can run its `__index` or `__len`,
  i.e. script code, which may call back into Rust; with a claim or a `&mut` held, that breaks I2 (reasoned). Today's
  argument conversion already runs first; the rule keeps it so.
- BMS' `unsafe_lua_modules` feature, which lets scripts load C modules and the unsafe standard libraries, voids every
  guarantee here: a C module can do anything.
- The guarantee is as strong as LuaJIT itself. LuaJIT isn't hardened as a sandbox: a JIT or parser bug is an escape this
  design can't close. Shipping a pinned, patched `luajit-src` is the mitigation.

### Findings
Twenty review rounds plus one external review (findings 60–73); every hole below was reproduced in LuaJIT unless marked.

| # | hole in the earlier draft | fix | where |
|---|---|---|---|
| 1 | named reference fields bypass the metamethods: `r.cache.address = 0xdead` | `const` scalar public ctype, private view | A.2 |
| 2 | the first fix, `const uint8_t __bms[N]`, is 1-aligned (Rust reads 8-aligned) and an array: `(r.__bms + 1e5)[0]` reads anywhere | `const uint64_t __b0 .. __bW` | A.2 |
| 3 | Rust reads cdata bytes without checking the ctype: `world.despawn(pos)` reads floats as an `Entity` (reasoned) | ctype id from the header | A.2, SF1 |
| 4 | LuaJIT rejects any whole-struct store into a type with a `const` field, even a valid `Dir3` | `istype`, then copy through a mutable view | A.6 |
| 5 | a finaliser frees a slot while Rust holds `&mut ReflectAllocator` (reasoned) | release at 0 queues; the sweep frees | A.4 |
| 6 | re-boxing an owned value leaves current caches dangling (reasoned) | in-place writes only | A.4 |
| 7 | a structural change inside a query loop leaves the batch dangling (reasoned) | per-row epoch check: error | C, SF2 |
| 8 | adding an asset or removing a resource moves or frees what a base points into, without an epoch (reasoned) | bump `structural` | §0 |
| 9 | `char` listed as a native field: a `uint32_t` store can make a surrogate | not an `FfiField` | B.2 |
| 10 | array fields of native values: `(m.data + 8)[0] = 1` writes past the struct | scalar-only ctypes | B.1 |
| 11 | nested struct fields return a `T &` that doesn't keep the parent alive: use after free | flattened, `const` copies | B.1 |
| 12 | `require("ffi")` after clearing `package.loaded` rebuilds it from `package.preload` | strip `preload` too | SF3 |
| 13 | `getfenv(f)` and `load`ed chunks see the runtime's globals | nothing privileged in globals | SF3 |
| 14 | flattened C thunk arguments accept any cdata with the same field names (`Quat` for `Vec3`): wrong values, not UB | `istype` guards | D.2, D4 |
| 15 | per-state `context` counters collide: a reference cached in state A passes `current` in state B and skips B's access checks (reasoned) | one global context counter | §0 |
| 16 | a reference passed by pointer to a C thunk skipped `current`, guards and `READ_ONLY` (reasoned) | checked in the wrapper | D.1 |
| 17 | `m.data` for an array field, even as a `const` copy, is an array cdata: pointer arithmetic | scalar-only copy with `__index` | B.1 |
| 18 | a `const` copy passed as `&mut` (to a C thunk or an erased call) silently loses the write | refused, by ctype id | A.2, D.1 |
| 19 | a query iterator kept in a global or coroutine and resumed in a later callback reads freed batch buffers; a nested query could overwrite the outer batch (reasoned) | `context` check per row; one buffer per iterator | C |
| 20 | owned values had `changed_tick = 0`: every typed store wrote to address 0 (reasoned) | a per-state dummy tick | A.2, A.6 |
| 21 | a reference on the right of a store was loaded with the field's ctype whatever its type: an `Entity` field could get float bits (reasoned) | `type_index` must match | A.6 |
| 22 | typed stores into assets skip `AssetEvent::Modified` (a bug, not UB) | assets write erased | A.6 |
| 23 | `jit.attach` hands scripts the runtime's metamethods; `__index(0x10, k)` casts the number to a view | strip all of `jit`; view casts guarded by `istype` | SF3 |
| 24 | `release` decremented the count inside `slots` from a finaliser (while Rust may hold `&mut`) or another thread (while `slots` reallocates) (reasoned) | release only enqueues; the sweep decrements | A.4 |
| 25 | a panic in a finaliser or epoch getter would unwind into LuaJIT (reasoned) | every `extern "C"` function catches panics | D.1 |
| 26 | a failed C thunk could still return its zeroed `out` slot, an invalid `Dir3` (reasoned) | raise before returning `out` | D.1 |
| 27 | runtime Lua looked up globals at call time: a script patching `bit.band` bypassed `READ_ONLY` | capture every global in the prelude | SF3 |
| 28 | a query iterator trusted its control variable: `iter(nil, -1e6)` read out of bounds | position in an upvalue, bounds-checked | C |
| 29 | a global `STRUCTURAL` is bumped by the render world in parallel: spurious SF2 errors in every query loop (reasoned) | one counter per `World` | §0 |
| 30 | `value_of` checked the source's type but not its enum guards (reasoned) | guards checked too | A.6 |
| 31 | a re-entrant callback overwrote the outer `context`: every outer reference went stale and outer query loops failed (reasoned) | save and restore around each entry | §0 |
| 32 | a nested callback's sweep freed the outer call's floating slots while Rust still held their pointers (reasoned) | sweep only at the outermost callback | A.4 |
| 33 | a nested callback's end freed the outer callback's batch buffers (reasoned) | freed per callback | C |
| 34 | native bodies read the shared `math` table, which scripts can patch: validation bypassed (a bug, not UB) (reasoned) | `NATIVE_ENV` copies | E |
| 35 | the iterator advanced `changed: Tick*` by `row * TICK_SIZE` elements: tick stores outside the column (reasoned from LuaJIT's pointer arithmetic) | `term.changed + t` | C |
| 36 | the iterator used the archetype row as the table row in sparse batches: another entity's component (reasoned) | `rows[row]` | C |
| 37 | the iterator stored pointers into `uintptr_t` fields, which LuaJIT rejects | `cast(UPTR, ...)` | C |
| 38 | thunks had no stated source for the world and context; on re-entry they would stamp the outer context (reasoned) | a thread-local, saved and restored | D |
| 39 | `require` loads bytecode files: with `io`, a script writes `string.dump` output to disk and requires it | text-mode Lua searcher | SF3 |
| 40 | the iterator read `batch.len`, `batch.structural` and `batch.context` from a buffer that may already be freed, to check whether it was freed (reasoned) | epochs copied into upvalues; checked before any read | C |
| 41 | `__newindex` called `value_of`, possibly a C to Rust call, between its `current` check and the store (reasoned) | right-hand side resolved first | A.6 |
| 42 | a `newproxy` finaliser runs script code at an allocation inside a metamethod, between `current` and the store: a despawn there frees the target | strip `newproxy` | SF3 |
| 43 | `getfenv(Vec3.length)` returned the native environment with the raw ctypes; `setfenv` swapped a validating constructor's `Vec3` or `sqrt` (supersedes the `NATIVE_ENV` copies of 34) | bodies use chunk locals, empty env | E |
| 44 | an erased call converting a table argument after claiming would run its metamethods, i.e. script code, under the claim (reasoned) | convert first | SF3 |
| 45 | an absent `Option<&T>` term (NULL column) still built a reference: `NULL + t * SIZE` is non-zero, passes `current`, and loads from a low address | `nil` for absent terms | C |
| 46 | `FromScript` skipped the world lookup for a current cache, and with it the claim: `f(&mut t.translation, &t.translation)` aliases (reasoned) | skip the lookup, never the claim | A.7 |
| 47 | an array copy's `[i]` implemented as `cast(ptr, a)[i]` reads `a[1e5]` | name table | B.1 |
| 48 | `FIELDS[type_index][k]` indexed nil for non-native types instead of going erased (a bug, not UB) | an empty table per type | A.5 |
| 49 | Lua run outside a BMS entry (a user's `mlua` call from a system holding `&mut T`) kept the last callback's context: its caches passed `current` and stored into the borrowed component (reasoned) | fresh context on the outermost exit; thunks error without an entry | §0, D |
| 50 | bodies were loaded through the global `load` when a type is imported, possibly after scripts ran: a script's `load` received the raw ctypes passed to the chunk | the prelude's `raw_load` | E, 03 |
| 51 | the iterator returned `batch.entities[row]`: indexing a pointer gives an `Entity &` into the batch buffer; kept in a global, it read freed memory next frame | return a copy, `ENTITY_CT(...)` (sunk) | C |
| 52 | read-only module proxies left the originals in `package.loaded` and as the string metatable's `__index`: both patchable (bugs between scripts, not UB) | proxies in both places; string metatable protected | SF3 |
| 53 | a C thunk's `&mut` argument checked `READ_ONLY` but not `ERASED_WRITES`: an asset written through a thunk never re-uploads (a bug, not UB) | both flags go erased | D.1 |
| 54 | Lua held raw pointers to epochs stored inline: a `LuaState` moved by a growing `Vec`, or a removed `StructuralEpoch` resource, left them dangling (reasoned) | each in an `Arc` the state co-owns | §0 |
| 55 | native values had no `__eq`: `e == target` compared cdata addresses, false for two copies of one entity (a bug, not UB) | generated `__eq` | B.1 |
| 56 | `io` writes any memory: `io.open("/proc/self/mem", "r+b")`, seek to an address from `tostring(cdata)` or `/proc/self/maps`, write | strip `io` and the unsafe parts of `os` by default | SF3, SF4 |
| 57 | with `io` gone, `require`, `dofile` and `loadfile` still read any file; a parse error quotes it (`package.path = "/home/u/.ssh/?"`): a leak, not UB | `dofile`/`loadfile` stripped; `require` only under script roots | SF3 |
| 58 | stripping from the shared `_G` was a denylist: findings 12, 23, 39, 42, 52, 56 and 57 were all entries it missed | host `_G` untouched; scripts get an allowlisted environment via `set_globals`; supersedes the strip list, the read-only proxies and the `rawset` wrapper | SF3 |
| 59 | `os.date(fmt)` passes the script's format to `strftime`: an invalid specifier is UB in C and aborts under MSVC (reasoned from `lib_os.c`) | `checked_date`: C89 specifiers only | SF3 |
| 60 | the global sweep at the end of "the outermost callback" freed floating slots of entries still running: another state's entry on another thread, or nested inside an erased call (reasoned) | `EntryFrame` frees only its own floating slots; the sweep is gone (supersedes 32) | §0, A.4 |
| 61 | owned values took typed stores without a claim: two parallel script systems holding one `StrongRef` race (reasoned) | owned values never get `TYPED_WRITE` (supersedes the dummy tick of 20) | A.6 |
| 62 | sparse-set terms were indexed with the table row: another entity's value, or past the array (reasoned) | per-row addresses filled by Rust | C |
| 63 | thunks for every all-native signature included `world.despawn`, whose observers run script code inside an FFI call; `lua_pcall` on the same state from an FFI call segfaults | thunks opt-in and world-free (supersedes 38) | D |
| 64 | the JIT forwarded a tag load across a whole-value store of a different IR type: payload stores under the wrong variant, invalid bit patterns | every store leaf by leaf, one scalar type per byte (supersedes 4's copy through a mutable view) | B.1, A.6 |
| 65 | a replaced `StructuralEpoch` (or a state moved to another `World`) is bumped where Lua doesn't look: despawns in query loops go unnoticed (reasoned) | `Arc::ptr_eq` in `EntryFrame::new` | §0 |
| 66 | `Assets::add` reallocates behind a resource write claim BMS can't hook: a typed asset read after it reads freed storage (reasoned) | asset references never typed | §0, A.6 |
| 67 | `nil` becomes NULL for a struct pointer parameter: `Vec3.scale(nil, 2)` dereferences NULL; the old "pointer arguments need no guard" note was wrong | `check` on every wrapper, D.1 included | D.1, D.2 |
| 68 | `erased_get(&mut ReflectReference)` into the cdata: `r.f = r` or a table argument touching `r` during conversion aliases it (reasoned) | copy out, write the cache back once | A.2, A.5, A.7 |
| 69 | one global ctype-id table: ids differ per state with declaration order and lazy imports (reasoned) | per state | A.2 |
| 70 | `istype(Vec3, Vec3)` is true for the ctype object; `cast` of it gives a pointer equal to its id; `rawequal` rejects it but stops the trace | scripts get constructor functions, never ctypes (no measured cost) | B.2, D.2 |
| 71 | immutable components got typed stores, which `reflect_mut` refuses today (a bug, not UB) (reasoned) | no `TYPED_WRITE` | A.6, C |
| 72 | nested coroutines overflow the C stack: `local function f() return coroutine.wrap(f)() end f()` segfaults (exists today) | `resume`/`wrap` with a nesting limit | SF3 |
| 73 | with a generated `__eq`, `v == nil` calls `__eq(v, nil)`, and guards written `a ~= nil` do too | `__eq` returns false for other types; guards use `istype` alone | B.1, D.2 |

### Checked, sound
- Typed loads and stores: `current` then the access, with no Rust and no script code in between (§0, the finaliser
  rule; `newproxy` not allowlisted).
- Aliasing (I2): Rust borrows end before Lua resumes; a callback from Rust bumps `context`.
- Output slots and `SCRATCH`: reachable only through wrapper upvalues; C thunks touch no world, so never re-enter Lua.
- `SF1`'s header offset holds for all cdata kinds; `int64` and complex cdata, which scripts make with `1LL` / `1i`
  literals without `ffi`, are rejected by the id lookup (verified by the external review).
- Re-entrancy: nested entries with query iterators, coroutines resumed across callbacks, and nested structural changes
  all hit the `context` or `structural` check; errors or stack overflow mid-metamethod leave no unsafe state.
- FFI calls and `memcpy` are barriers for load forwarding (IR dumps); `push_counted` retains before `ffi.gc`, failing
  safe.
- Counts: only `push_counted` builds a counted reference; scripts can't copy a cdata's bytes into a new one. `retain`
  aborts on overflow like `Arc`, and a slot whose generation reaches `u32::MAX` is retired rather than reused, so an
  old id can never match a new value.
- Guarded enum leaves: the guard checks and the access run in the same metamethod.
- Loads through `const` pointers (the epochs) aren't treated as read-only by LuaJIT: no `READONLY` flag is emitted
  for them, and a loop with a C call that bumps the epoch sees every bump (verified).
- Scripts can call generated constructors of `NICHE_FREE` types only; every bit pattern they can produce is valid. No
  ctype object, raw or `const`, enum or `C_READ_ONLY`, is ever handed to scripts (B.2, L6).
- `Dir3`'s unit length is a library invariant, not a validity one (B.2).

---

## Use cases

| # | script | today | new | concepts |
|---|---|---|---|---|
| U1 | query loop over native components | C to Rust call per field | loads and stores | A, B, C |
| U2 | `get_component`, then fields | C to Rust call per access | one C to Rust call, then loads | A.7 |
| U3 | resources, callback arguments | C to Rust call per access | one refresh per callback, then loads | A.7 |
| U4 | maths on native values | C to Rust call + slot per operator | C call (D.2) or inline (E) | B, D, E |
| U5 | `Changed` / `Added` | Rust filter | tick compare in Lua | C |
| U6 | enum payload with an overlay | C to Rust call | tag compare + load | A.3, B.1 |
| U7 | `Vec`, map, `String` fields | C to Rust call | C to Rust call | A.3 |
| U8 | script-created non-native value | `Arc` | slot + count | A.4 |
| U9 | value stored across calls | `ScriptValue` with an `Arc` | `ScriptValue` with a `StrongRef` | A.4 |
| U10 | structural change during a callback | — | next access refreshes; inside a query loop, an error | §0, C |
| U11 | matrices and other nested values | C to Rust call per access | flattened: loads, `const` copies | B.1 |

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
world.get_component(e, Health).current = 10   -- erased: one C to Rust call; the store fills the cache, then 1 store + tick
```
World functions never get C thunks (D5), so `get_component` stays a C to Rust call; later accesses in the same callback
are loads.

**U3: resources and callback arguments**
```lua
local time = bms.time                                   -- made once on import
function on_update(rows) local dt = time.delta_secs end -- first access per callback refreshes (C to Rust call), then loads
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
local p = target.Point   -- cache at the payload; the path's guard is [tag == Point]
p.x = 1                  -- 1 tag load + compare, 1 store; a different variant is an error (as today)
local o = Some(Vec3(1, 2, 3))   -- a local Option<Vec3>: the same guards, from flat_fields
local y = o.Some.y              -- 1 tag compare + 1 load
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
name = nil                             -- finaliser queues a release; applied later → 0 → freed, generation + 1
```
Same speed as today; a stale id is now an error instead of a dangling pointer (I5).

**U9: stored across calls**
```lua
world.send_event(Damaged { target = e, amount = 10 })   -- payload: a ScriptValue holding StrongRefs
```
Messages, script components, curried receivers and user resources hold `StrongRef`s: `Clone` retains, `Drop` releases.

**U10: structural change during a callback**
```lua
local player = world.get_component(p, Health)
world.spawn(Bullet)          -- bumps `structural`
player.current = 5           -- stale: re-resolves (one C to Rust call), then stores

for e, h in query(Health) do
  if h.current <= 0 then world.despawn(e) end   -- error on the next row: "use commands"
end
for e, h in query(Health) do
  if h.current <= 0 then commands.despawn(e) end   -- applied after the system: no change during the loop
end
```

**U11: nested values**
```lua
local m = Mat3.from_rotation_z(a)   -- flattened ctype: 9 floats
local x = m.x_axis.x                -- const copy, sunk: 1 load
m.x_axis = Vec3(1, 0, 0)            -- 3 stores; m.x_axis.x = 1 is an error
```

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
| R4 | one `EntryFrame` per script entry owns its floating slots, batches and saved context; no global sweep | §0, A.4 |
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
| L3 | `FfiField::flat_fields` in the ffi crate: scalar leaves with offsets, `const`-ness and enum guards | B.1 |
| L4 | nested fields of values read as `const` copies; write-through only through references | B.1 |
| D4 | every C thunk and native body wrapper guards its arguments with one `check` helper (`istype` alone, never `~= nil`), accepting matching references | D.2 |
| SF1 | Rust reads the ctype id from LuaJIT's `GCcdata` header, offset checked at startup | A.2 |
| SF2 | a structural change inside a query loop is an error; one `structural` counter | C |
| SF3 | the host keeps the real `_G`; after the prelude, `set_globals` swaps in an allowlisted script environment, one per context (shared contexts still share globals); text-mode loading only | Soundness |
| SF4 | the allowlist excludes filesystem and process access (`io`, `os.execute`, ...); opting back in is per state and voids the no-UB guarantee. Other runtimes adopt the same allowlist later | Soundness |
| F1 | typed access is granted, never revoked: `TYPED_READ` / `TYPED_WRITE` from the resolve that proved them; owned values typed reads only; assets fully erased; immutable components never `TYPED_WRITE` | A.6 |
| D5 | C thunks are opt-in (`#[script_bindings(thunk)]`) and only for world-free functions; world functions stay erased | D |
| L5 | every store into world memory is generated leaf by leaf from `flat_fields`: one scalar type per byte | B.1 |
| C2 | sparse-set terms: Rust fills per-row addresses and tick pointers | C |
| L6 | scripts construct native values through the generated, LAD-declared `T.new`; `T(...)` is an undocumented shorthand; scripts never hold a ctype object | B.2 |

**Open**
- R8: deferred (A.8).
- Whether a change-tick store from Lua also needs Bevy's column summary tick.
- How native constructors check library invariants (`Dir3`).
