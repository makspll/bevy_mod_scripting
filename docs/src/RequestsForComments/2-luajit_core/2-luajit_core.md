# LuaJIT Core Design

Status: draft, open for comments.

**Goal.** ECS access from LuaJIT at close to native speed. Rust owns the data and lays out memory; Lua runs the
per-entity logic. The design is LuaJIT-only, but concept A changes `ReflectReference` and the allocator for every
language.

**Why scripts are slow today.** Every field access from a script is a call from Lua into Rust through the Lua C API.
Each call claims access, finds the value in the world, walks a reflection path, converts the result to a
`ScriptValue` and releases the claim. That costs around a microsecond, and LuaJIT can't compile a loop that makes such
a call, so the whole loop runs in the interpreter. A query loop touching three fields makes three of these calls per
entity.

**The idea.** Do the expensive part (claiming, finding, validating) once in Rust, hand Lua the resulting address, and
let LuaJIT compile field accesses into plain loads and stores. Everything that can't be done that way stays on
today's path. Most of this document is about when a handed-out address may still be used, and about making sure a
script can never turn that power into undefined behaviour.

| Concept | Summary |
|---|---|
| **A. References** | `ReflectReference` becomes `Copy` plain data with its resolved address cached inline; LuaJIT holds it as cdata |
| **B. Native types** | explicitly registered types get a C layout from the ffi crate, so Lua reads and writes them as memory |
| **C. Batched iteration** | one C call per table fills a batch of per-row pointers; Lua turns rows into references |
| **D. C thunks** | registered functions over native types are called through the FFI, not the Lua C API |
| **E. Native implementations** | hand-written Lua bodies for small hot functions, inlined by the JIT |

**How to read this.** The [walkthrough](#walkthrough-one-line-through-every-layer) follows one script line through
every concept and says which section keeps each step safe. [§0](#0-foundation) defines the vocabulary, the costs and
the five invariants every later section upholds. Sections A–E each start from what the previous ones built.
[Soundness](#soundness) shows how scripts are kept away from the FFI, and lists every rule in one place.
[Decisions](#decisions) records what was chosen; the [findings appendix](#appendix-findings) records how the design got
here. The implementation pages hold the complete types and signatures, with the invariant each method upholds:
[01 Allocator](01_allocator.md), [02 ReflectReference](02_reflect_reference.md),
[03 Native implementations](03_native_implementations.md),
[04 Batched iteration](04_batched_iteration.md), [05 Access plans](05_access_plans.md).

---

## Walkthrough: one line through every layer

```lua
function on_update()
  for e, t in query(Transform) do
    t.translation.x = 5
  end
end
```

**Today**, Rust builds a Lua table with one userdata per matching row. `t.translation` is a C to Rust call: it claims
the component, looks the entity up, walks to `translation` and returns a new userdata. `.x = 5` is a second C to Rust
call that does all of that again and converts `5` through `ScriptValue`. That's two calls and two allocations per
entity, and the loop never compiles.

**With this design:**

1. **Before any script runs**, the runtime prelude loads with full access to LuaJIT's `ffi` library. It declares the C
   types (ctypes), builds the metatables and keeps everything it needs in local variables that its closures capture
   (upvalues). Then BMS swaps the global table for an allowlisted script environment. The script that defines
   `on_update` can't reach `ffi`, a ctype or a raw pointer, and every later step depends on that.
   ([Soundness: script boundary](#script-boundary-sf3))
2. **BMS calls `on_update`.** Entering script code creates an `EntryFrame`. The frame sets the state's epoch to a
   fresh value, so any address cached during an earlier callback is now stale. It also takes ownership of
   anything this entry allocates. ([§0 Epochs](#epochs))
3. **`query(Transform)`** makes one C call into Rust per table. Rust claims access and fills a batch: the entity list,
   each row's `Transform` address and change-tick pointer, and a template reference holding the base and the
   type. The batch belongs to the entry's frame. The script only gets a step function and an opaque state, never the batch.
   ([C](#c-batched-iteration))
4. **Each loop step** calls the iterator. It checks the state's epoch against the batch's: still the callback that filled it,
   and no entity has moved since. Then it copies the template into a new reference
   and stamps its cache with this row's address, the batch's epoch and, because the query claimed
   `&mut Transform`, the row's tick pointer. The filled cache is the reference's grant: an address means it may
   be read as memory, a tick pointer means it may be written. `t` is a `ReflectReference` cdata: plain bytes, which a
   compiled loop doesn't even allocate. ([A.2](#a2-the-new-reflectreference), [C](#c-batched-iteration))
5. **`t.translation`** runs the reference's `__index`. `Transform` is a native type, registered with a C layout, so
   `FIELDS[t.type_index].translation` gives a byte offset and says the field is a struct. The result is a child
   reference whose cached address is `t`'s plus that offset. No call is made and no memory is read.
   ([A.3](#a3-paths), [A.5](#a5-reads), [B](#b-native-types))
6. **`.x = 5`** runs `__newindex` on the child. It checks that the cache is writable (it holds a tick pointer) and
   current: a few loads and compares, which LuaJIT hoists out of the loop. Then it stores `5` as an `f32` at the
   address, and writes the system's tick into the row's change tick so `Changed<Transform>` keeps working.
   ([A.6](#a6-writes-write-through-d2), [B.1](#b1-scalar-only-ctypes))
7. **`on_update` returns** and the `EntryFrame` drops. It applies queued releases, drops the batch, and sets a fresh
   epoch. If the script stashed `t` in a global, it's stale from now on. ([§0](#epochs), [A.4](#a4-ownership))

Once compiled, each entity costs a few address computations, one `f32` store and one tick store. There's no call
and no allocation.

**What each step trusts, and where that trust is earned.** Every step replaces a check Rust used to make on every
access with a fact Lua cached earlier. The rest of the document is about keeping those facts true:

| step | the cached fact | what could break it | earned in |
|---|---|---|---|
| 1 | scripts can't touch the FFI | a missed global, a loader, a metatable that leads back to the host | [Soundness](#script-boundary-sf3) |
| 2, 7 | an address from this callback is used only in this callback | Rust running between callbacks, nested callbacks, Lua run outside any callback | [§0 Epochs](#epochs) |
| 3, 4 | the batch's pointers point at live storage | a spawn or despawn in the loop body, an iterator kept past its callback | [C](#c-batched-iteration) |
| 4, 5 | a reference is data scripts can't forge or redirect | writing cache fields, pointer arithmetic, the wrong cdata passed to Rust | [A.2](#a2-the-new-reflectreference) |
| 5 | `translation` sits at a fixed offset | `Vec` elements, enum variants, `Box` | [A.3](#a3-paths) |
| 6 | the store is permitted and leaves memory valid | read-only access, immutable components, assets, invalid bit patterns | [A.6](#a6-writes-write-through-d2), [B](#b-native-types) |
| 6 | no Rust borrow overlaps the store | Rust code holding a borrow while it calls back into Lua | [§0 Invariants](#invariants) (I2) |
| — | values scripts create are freed exactly once | GC finalisers that run at any allocation, parallel script systems | [A.4](#a4-ownership) |
| — | calling Rust from compiled code is safe | re-entering Lua from inside an FFI call, `nil` passed as a pointer | [D](#d-c-thunks) |

---

## 0. Foundation

This section fixes the vocabulary used everywhere else: what each kind of call from Lua into Rust costs, what keeps
LuaJIT compiling, who is trusted, the invariants no section may break, and the epoch that decides whether a cached
address may be used.

### Crossings
Every Lua → Rust interaction is one of three kinds. Costs are per call on x86-64, LuaJIT 2.1:

| term | mechanism | cost |
|---|---|---|
| **C to Rust call** | a `lua_CFunction` called through the Lua C API; arguments and results go through `ScriptValue` | ~0.3–2 µs; the trace stops |
| **C call** | an `extern "C"` function called through the FFI; arguments are numbers and pointers | ~2 ns (D.2) to ~20 ns with a result allocation (D.1); compiled into the trace |
| **no call** | an FFI load or store | ~1 ns |

A **trace** is a stretch of Lua that LuaJIT has compiled to machine code, typically a loop body. LuaJIT can't compile
a call through the Lua C API, so a C to Rust call ends the trace and the rest runs in the interpreter. An FFI call is
compiled like any other instruction. A **C thunk** is a generated `extern "C"` function that a C call goes to (D). A
**native type** is a type registered with a C layout (B). **Erased** means today's path: a C to Rust call that works
on a `dyn PartialReflect`.

Two LuaJIT optimisations matter throughout:
- **Allocation sinking**: a cdata that never escapes a trace is never allocated. Its fields live in registers. A
  `Vec3` built, used and dropped in a loop costs nothing.
- **Hoisting**: a load whose value can't change inside a loop is done once, before the loop. LuaJIT assumes any call
  may write any memory, so a loop that makes a C call reloads everything every iteration.

### JIT rule
Hot code must stay inside a trace, and must get there with **no trace aborts once warmed up**. An abort isn't only a
slow iteration. LuaJIT retries an aborted loop after a penalty that doubles with random jitter, and blacklists it past
a limit ([`lj_trace.c`](https://github.com/LuaJIT/LuaJIT/blob/v2.1/src/lj_trace.c#L392-L414)). The generator is
seeded per process, so a loop that keeps aborting is compiled in some runs and interpreted for good in others
(measured: the same S1 build at 1.2 or 15 ms of integrate, about one run in three). A per-row loop that aborts has no
stable speed. The test is an abort count over steady-state frames, which doesn't depend on that luck; timing a single
run can't show it. Concretely:
- **Metamethods have a call-free fast path.** The runtime's metamethods on references and native values (`__index`,
  `__newindex`, operators: A.5, A.6, B.1) are Lua functions. On their fast path they do only FFI loads and stores, C
  calls and Lua calls: no C to Rust calls and no varargs (`...` stops the trace). Their slow path (`refresh`,
  `erased_get`, `erased_set`) is a C to Rust call and ends the trace.
- **No tail calls on hot paths.** LuaJIT counts every tail call it records towards the loop unroll limit (15,
  [`lj_record.c`](https://github.com/LuaJIT/LuaJIT/blob/v2.1/src/lj_record.c#L893-L895)). A loop body with enough
  metamethod hops aborts ("loop unroll limit reached") and is blacklisted, so it runs interpreted. The runtime writes
  `return (f(x))`, which is a call plus a return (measured: S1's integrate loop, 50× slower before).
- **C thunks never touch the `lua_State`, the world or script code.** They are opt-in and only for world-free
  functions (D). A thunk that reached the world could run hooks and observers, i.e. script code, inside an FFI call.
  Re-entering the `lua_State` from inside an FFI call crashes LuaJIT (verified, JIT on and off), and a Lua error
  would unwind through Rust frames.
- **C call signatures are scalar.** A C call compiles only if every argument and the return value is a number,
  pointer or enum. A struct passed by value aborts the trace
  ([`lj_crecord.c`](https://github.com/LuaJIT/LuaJIT/blob/v2.1/src/lj_crecord.c#L1179-L1181)).
- **Passing a pointer prevents sinking.** A cdata whose pointer is passed to a C call is never allocation-sunk
  ([`lj_opt_sink.c`](https://github.com/LuaJIT/LuaJIT/blob/v2.1/src/lj_opt_sink.c#L121-L126)). This is why D
  passes fields instead of pointers. Casting one to a pointer does the same: the pointer can end up in a trace
  snapshot, which keeps the cdata alive (measured: `ffi.cast(VIEW, child)` cost 64 bytes per child). So the runtime
  reads a reference it builds through its public words and builds it with one constructor call (A.2).
- **Hot iterators are fixed functions, not closures.** A compiled loop guards on the iterator function's identity.
  A fresh closure per `query` call failed that guard in every later callback, and each row went through an exit into
  a side trace that couldn't sink its references (measured: 68 bytes per row). So the step functions are printed once
  per term count and the position lives in a state cdata (C).
- **Runtime functions that make closures don't return on a hot path.** Returning from a function that created a
  closure emits `UCLO`, which LuaJIT can't compile ("NYI: bytecode 50"): `iter_for` aborted on every `query` call
  until the build moved into its own function. Short setup loops over a few items abort too ("leaving loop in root
  trace"), so per-call setup such as reading a query spec happens in Rust, in the C to Rust call it needs anyway.
- **A side trace needs a free register.** A side trace starts from the parent trace's registers and needs one spare
  to shuffle them; with every register live at the exit it can't be assembled ("NYI: register coalescing too
  complex", [`lj_asm.c`](https://github.com/LuaJIT/LuaJIT/blob/v2.1/src/lj_asm.c#L2063-L2097)). Extra frames in a
  hot loop raise that pressure, which is why the per-row loop stays a plain `for` (C).

### Trust model
Scripts are untrusted: no Lua a script can write may cause undefined behaviour (UB). A script may still have bugs,
read wrong values or leak addresses; what it must never do is corrupt memory, read an invalid bit pattern into Rust, or
break Rust's aliasing rules.

Trusted code: Rust, the runtime's own Lua (the prelude: metatables, wrappers, iterators), and native bodies (E), which
are shipped by binding crates or installed from Rust.

Throughout, **(verified)** means the behaviour was reproduced in LuaJIT 2.1; **(reasoned)** means it was argued from
source code or from Rust's rules without a reproduction.

### Invariants
The invariants aren't new rules. They're Rust's own safety rules, restated for a world where Lua holds raw addresses.
Rust lists what is undefined behaviour in the
[Reference](https://doc.rust-lang.org/reference/behavior-considered-undefined.html); three entries matter here:
- **Dangling access**: loading from or storing to memory that was freed or reused. A `&T` must point at a live `T`
  ([Book ch. 4.2, dangling references](https://doc.rust-lang.org/book/ch04-02-references-and-borrowing.html#dangling-references)).
- **Breaking the aliasing rules**: while a `&mut T` is alive, nothing else may read or write that `T`; while a `&T`
  is alive, nothing may write it ([Book ch. 4.2](https://doc.rust-lang.org/book/ch04-02-references-and-borrowing.html#mutable-references),
  [Rustonomicon: aliasing](https://doc.rust-lang.org/nomicon/aliasing.html)).
- **Producing an invalid value**: a `bool` other than 0 or 1, an enum tag that names no variant, a zero `NonZeroU32`.
  It's UB the moment Rust reads it, even if nothing looks at the value
  ([Rustonomicon: what unsafe can do](https://doc.rust-lang.org/nomicon/what-unsafe-does.html)).

The fourth rule is how Rust stays safe at all: **safe code must not be able to cause UB**, however it's written; only
`unsafe` code is trusted to uphold the rules, and it must do so for every input safe code can give it
([Rustonomicon: safe and unsafe](https://doc.rust-lang.org/nomicon/safe-unsafe-meaning.html)). Here scripts play
safe code, and the prelude plus Rust play `unsafe` code. Every section upholds these five invariants; each later
rule names the one it serves.

| # | invariant | Rust rule it upholds | enforced by |
|---|---|---|---|
| I1 | a cached address is used only while its epoch is current | dangling access | an epoch check before every typed load and store |
| I2 | no Rust reference is alive while Lua runs | aliasing | every resolve claims, reads the address and releases; only the address reaches Lua |
| I3 | scripts never hold a ctype, a raw pointer, or a constructor that skips validation | safe code can't cause UB | scalar-only ctypes, constructor functions, upvalues, the script boundary |
| I4 | Rust never reads an invalid bit pattern | invalid values | stores through scalar leaves, one scalar type per byte; `const` fields; ctype checks |
| I5 | a reference to a freed allocation is an error, never UB | dangling access | generational allocation ids |

**I1: cached addresses go stale.** An address is a fact about the world at one moment. A despawn moves the table's
last row into the freed row, so a cached address now points at another entity's `Transform`. A column that grows
reallocates and frees the old storage. Every typed access first checks that nothing which could have changed the
address has happened since it was cached ([Epochs](#epochs)).

**I2: Lua runs only while Rust holds no borrows.** Rust may hold a `&mut Transform` and call into Lua, for example a
user's system that holds `Query<&mut Transform>` and runs a script. If Lua then stores into that component, two
mutable accesses overlap: UB under Rust's rules even if no value ends up wrong. So every Rust resolve (in
`erased_get`/`erased_set`, argument conversion, batch fills) claims access, computes the address and releases before
returning. Lua gets the address, never a borrow. Rust that calls into Lua while it holds a borrow opens an entry
with a fresh epoch (below), which makes every cached address re-resolve, and re-claim, before use.

**I3: scripts can't reach the FFI's raw power.** A ctype object builds values without validation:
`NonZeroU32C()` is a zero `NonZeroU32`, an invalid value Rust would later read. A raw pointer reads and writes
anywhere. So everything a script can hold is a value of a scalar-only ctype (A.2, B.1), and scripts build values
through constructor functions (B.2). Batches, output slots and ctypes stay in upvalues that scripts can't reach
([Soundness](#soundness)).

**I4: every byte Rust reads is valid for its type.** A `bool` holding `2`, a `NonZeroU32` holding `0` or an enum tag
out of range is UB the moment Rust reads it. Lua stores only through scalar leaf types, which LuaJIT converts
correctly (a `bool` store writes `0` or `1`). Fields whose type has invalid patterns are `const`. Rust checks the ctype
of every cdata before reading it (A.2).

**I5: freed values are detected.** A Lua reference can outlive the value it points at. Allocation ids carry a
generation that bumps when the slot is freed, so a stale id is an error (A.4).

### Epochs
One counter per state decides whether a cached address may be used. A reference records it when it's resolved, and
`current` compares it with the live value:
```rust
static NEXT_EPOCH: AtomicU64;   // starts at 1; 0 means "never resolved"
fn fresh() -> u64 { NEXT_EPOCH.fetch_add(1, Relaxed) }
struct LuaState { epoch: Arc<AtomicU64>, this_run: Arc<AtomicU64>, ctypes: CtypeTable, .. }   // per state

thread_local! { static ENTRIES: RefCell<Vec<EntryRecord>> }   // live entries on this thread, any state (core)
struct EntryRecord { epoch: Arc<AtomicU64>, dirty: bool }

/// Called by every successful global write claim: the only way to reach anything that can move or free memory a
/// base points into (archetype moves, despawns, column reallocation, resource insert/remove).
fn structural_change() {
    ENTRIES.with(|e| for r in e.borrow_mut().iter_mut() { r.epoch.store(fresh(), Relaxed); r.dirty = true })
}
```
```lua
local EPOCH = ffi.cast("const uint64_t*", C.bms_epoch(state))   -- read once
local function current(r)   -- 2 compares on the cache words (A.2); hoisted out of loops that make no C call
  return r.__b0 ~= 0 and r.__b2 == EPOCH[0]          -- address, epoch
end
local function writable(r)  -- only a resolve under a write claim fills changed_tick (A.6)
  return r.__b1 ~= 0 and current(r)                  -- changed_tick
end
```

**A structural change makes every live entry on its thread stale.**
- **It's called by the global write claim itself.** Moving rows needs `&mut World`, and every path to `&mut World`
  in BMS and its bindings first claims `WorldAccessRange::Global` for writing (`with_world_mut_access`, or the claim
  before `cell.world_mut()`). Bumping inside that claim, rather than beside each world function, means no path that
  keeps the claim contract can miss it. A narrower claim (one component or resource) can't move rows. A global write
  that moves nothing only costs a false invalidation, on a call that's already slow.
- The claim runs in a C to Rust call on the thread of the entry that made it, so the thread-local stack reaches every
  state that may hold a cache into the moved rows: the running entry and every entry it's nested in. A state with no
  live entry has a fresh epoch already (below).
- One epoch covers rows and resources (SF2). Resource inserts are rare, so the false invalidations they cause in
  component caches don't matter.
- Assets need no bump, because asset references never cache an address (A.6). `Assets::add` needs only
  `&mut Assets<T>`, a resource write claim BMS can't hook, so no counter could follow it.
- Other worlds don't interfere. With pipelined rendering, the render world spawns and despawns every frame on its own
  thread, in parallel with the main world's scripts; its changes reach only that thread's entries. A render task run
  on a script's thread (stolen inside a `scope`) can only cause a false invalidation.

**Every entry takes a fresh epoch.** Rust code between callbacks can hold borrows, run systems and change anything
without a structural change. A reference resolved in one callback is therefore re-resolved, and re-claimed, in the
next.

**Every entry into script code is one `EntryFrame`.** That covers:
- callbacks, and script top-level code on load and reload;
- nested callbacks started from inside a C to Rust call (`world.trigger` running a script observer);
- **a Lua function Rust holds**, when Rust calls it: a script passed it to a Rust function, or stored it as a
  callback. Today such a function is called directly (`script_value.rs`, `called.call(..)`), and with cached
  addresses that's a hole. A safe binding `fn f(r: Mut<T>, cb: DynamicScriptFunction)` calls `cb` while it holds the
  borrow; without a fresh epoch, a reference `cb` cached earlier in the same callback passes `current` and stores
  into the borrowed `T` (reasoned; today the claim catches it). The wrapper Rust builds around a Lua function opens
  an `EntryFrame`, like any other entry.

The frame owns everything that lives for one entry, and its `Drop` runs on errors and panics too:
```rust
struct EntryFrame<'a> {
    state: &'a LuaState,
    outer: Option<(u64, Tick)>,       // the enclosing entry's epoch and THIS_RUN, when nested in this state
    batches: Vec<BatchBuffer>,        // query batches made in this entry (C)
}
impl EntryFrame<'_> {
    fn new(state: &LuaState, this_run: Tick) -> Self {
        let outer = state.in_entry().then(|| (state.epoch.load(Relaxed), state.this_run.load(Relaxed)));
        state.epoch.store(fresh(), Relaxed);
        state.this_run.store(this_run, Relaxed);   // the running system's change tick
        ENTRIES.with(|e| e.borrow_mut().push(EntryRecord { epoch: state.epoch.clone(), dirty: false }));
        ..
    }
}
impl Drop for EntryFrame<'_> {
    fn drop(&mut self) {
        let record = ENTRIES.with(|e| e.borrow_mut().pop()).unwrap();
        match self.outer {
            Some((epoch, this_run)) => {
                if !record.dirty { self.state.epoch.store(epoch, Relaxed) }   // else keep the fresh one
                self.state.this_run.store(this_run, Relaxed)
            }
            None => {
                self.state.epoch.store(fresh(), Relaxed);
                allocator.drain_releases();        // outermost only (A.4)
            }
        }
    }   // batches drop here
}
```
Each step of that code exists because of a specific failure:
- **A fresh epoch per entry.** References cached in the previous callback must not pass `current` in this one.
- **Restore the outer epoch when a nested entry ends, unless dirty.** A callback can run inside another:
  `world.trigger` from a script runs a script observer before returning. If the nested entry's epoch stayed, every
  reference the outer callback holds would go stale, and its query iterators would fail their epoch check (C).
  Restoring is as sound as returning from any C to Rust call: Rust holds no borrow once it returns. A structural
  change during the nested entry marked every record on the stack dirty, so the outer one keeps the fresh epoch.
- **A fresh epoch when the outermost entry ends.** Lua can run outside any entry: a user's own `mlua` call from a
  Rust system holding `Query<&mut Transform>`. With the last callback's epoch still set, its cached references
  would pass `current` and store into the borrowed component (reasoned). With a fresh one every cache is stale, the
  erased path finds no world and errors, and so do iterators.
- **Restore `THIS_RUN` too.** A nested observer belongs to another system with its own change tick. If its tick
  stayed, the outer callback's later typed stores would be stamped with it, and `Changed<T>` filters would miss or
  repeat them (a bug, not UB).
- **The exclusive guard and its `RegistryCache` are kept per state, not built per entry.** The registry slots are
  `Arc` handles, so they see later registrations. A `GuardCache` keeps the guard between entries and rebuilds it only
  for another world or if a claim is still held. Each entry rebinds the kept guard's `UnsafeWorldCell` to its own
  `&mut World` (a cell from an earlier borrow can't be reused under a new one) and gets a scope with its own validity
  flag, so clones handed out by earlier entries stay invalid. An empty callback took 293 ns building both, 128 ns
  with the cache kept, 81 ns with the guard kept too (findings 96, 99). With the cache shared, the
  `CurrentScriptAttachment` slot is set per entry and restored when a nested entry ends. Open: rebuilding when one
  of the cached resources is replaced rather than mutated.

**Epoch values come from one global counter.** With a counter per state, a `StrongRef` cached in state A's
callback 5 and pushed into state B during B's callback 5 would pass `current` and skip B's access checks (reasoned).

**Epochs live in their own heap allocations.** Lua keeps raw pointers to `EPOCH` and `THIS_RUN` (the running
system's change tick, written by typed stores, A.6). So each lives in an `Arc<AtomicU64>` the state co-owns, never
inline in a struct that can move: a `LuaState` in a `Vec` of contexts moves when the `Vec` grows, and would leave the
prelude's pointer dangling (reasoned).

**Hoisting cuts both ways.** In a compiled loop whose body makes no call, LuaJIT loads the epoch once, before the
loop. A body that makes a C call (a C thunk) reloads it every iteration, because LuaJIT assumes the call may have
written it. The converse is a rule: Rust that runs during a trace without appearing in it as a call must never move
rows, free slots or bump an epoch, because a hoisted check would miss it. That covers `ffi.gc` finalisers
(`bms_release_ref`, run by the GC at any allocation), mlua userdata `Drop` and debug hooks. It also rules out script
code that runs that way: a `newproxy` finaliser runs script code at an allocation inside a metamethod, between
`current` and the store, and a despawn there would free the store's target (verified). `newproxy` isn't in the script
environment ([SF3](#script-boundary-sf3)).

---

## A. References

**Builds on:** §0's epochs and invariants. **Solves:** steps 4–6 of the walkthrough need a reference that is cheap to
create and copy, and that carries its address so a field access becomes a load. A changes the reference itself, its
paths, who owns the values it points at, and how reads and writes use the cached address. B then decides what may be
read and written there.

### A.1 Today
A reference is an identity plus a path. It never stores an address:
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
The reference is heap-backed (the path is a `Vec`, the owned base an `Arc`), so Lua holds it as userdata and every
access needs Rust.

### A.2 The new `ReflectReference`
The reference becomes plain data that LuaJIT holds as cdata, with the resolved address cached inline:
```rust
#[repr(C)] #[derive(Clone, Copy)]
pub struct ReflectReference {
    pub cache: AddressCache,     // read by Lua
    pub type_index: u32,         // read by Lua: interned TypeId of the value at the end of the path
    pub base: ReflectBase,       // opaque to Lua
    pub path: PathRef,           // opaque to Lua (A.3)
}
#[repr(C)] #[derive(Clone, Copy)]
pub struct AddressCache {       // also the reference's grant (F1, A.6)
    pub address: usize,          // 0 = erased; else the address of the value itself, never a prefix (A.3)
    pub changed_tick: usize,     // 0 = no typed stores; else the &mut Tick they write
    pub epoch: u64,              // the state's epoch when resolved (I1)
}                                // enum guards live in the interned path, not here (A.3)
#[repr(C, u8)] #[derive(Clone, Copy)]
pub enum ReflectBase {
    Component(Entity, ComponentId),
    Resource(ComponentId),
    Owned(AllocationId),                  // was an Arc (A.4); never cached
    Asset(UntypedAssetId, ComponentId),   // was a strong handle; weak now (A.4); never cached
}
```
- **The cache is the grant.** "Grant" means what Lua may do without asking Rust: a filled `address` grants typed
  reads, a filled `changed_tick` grants typed stores. A resolve fills `address` only for bases Lua may read as
  memory, and `changed_tick` only when it took a write claim on a mutable component (A.6). There are no separate
  flags, so Rust's single write-back of the cache (below) always carries the grant that matches it.
- There's one generic ctype for every reference. Its metamethods dispatch on `type_index` (R5).
- Copying a reference is a byte copy, both in Lua (`REF_CT(other)`, as the iterator does with its template) and in
  Rust (`Copy`). A reference built inside a trace is allocation-sunk.
- `Eq` and `Hash` ignore the cache: two references to the same place are equal whatever they cached.

**Scripts see opaque `const` scalars; the runtime reads the same words and never writes them.** A cdata does some
things before any metamethod runs, and they can't be turned off. Named fields are read and written directly, and
arrays allow pointer arithmetic. So the public ctype has neither. The runtime reads the words by name, and makes a
reference, or changes one, only through the constructor, which writes every word at once:
```lua
ffi.cdef[[
typedef struct { uintptr_t address, changed_tick; uint64_t epoch; } AddressCache;
typedef struct { const uint64_t __b0, __b1, /* ... */ __bW; } ReflectReference;   // public: scalars only, 8-aligned
typedef struct { AddressCache cache; uint32_t type_index; uint8_t identity[N]; } ReflectReferenceView;
]]  -- W, N, every offset and the word packing (little-endian) are checked against Rust at startup
local REF_CT = ffi.metatype("ReflectReference", { __index = index, __newindex = newindex })
local VIEW   = ffi.typeof("ReflectReferenceView*")   -- upvalue of the runtime only: refresh's pointer to Rust

-- __b0 address, __b1 changed_tick, __b2 epoch, __b3 type_index | (identity...) << 32, __b4 .. __bW identity
local function type_index_of(r) return tonumber(band(r.__b3, LO32)) end   -- cost: 1 load, 1 and
local child = REF_CT(r.__b0 + f.offset, r.__b1, r.__b2, bor(band(r.__b3, HI32), f.type_index), r.__b4, ...)
```
`ffi.cast(VIEW, r)` would be shorter, but the pointer it makes can sit in a trace snapshot and keep `r` from being
sunk (measured: 64 bytes per child; [JIT rule](#jit-rule)). Word loads are plain loads, which LuaJIT re-does after
any C call that may write memory
([`lj_opt_mem.c`](https://github.com/LuaJIT/LuaJIT/blob/v2.1/src/lj_opt_mem.c#L850-L866)), so a cache Rust rewrote
is never read stale. The view is used only on the slow path, to hand Rust the reference's address.
Each candidate public layout, and what a script can do with it before any metamethod runs (all verified):

| public layout | script code | result |
|---|---|---|
| named fields (`AddressCache cache; ...`) | `r.cache.address = 0xdead` | a direct store; the next typed store writes to `0xdead` |
| a `const` array (`const uint8_t __bms[N]`) | `(r.__bms + 1e5)[0]` | pointer arithmetic: an arbitrary read; also 1-aligned, while Rust reads the bytes 8-aligned |
| `const` scalars (`__b0 .. __bW`) | `r.__b0`, `r.__b0 = 1` | a number; "attempt to write to constant location" |

Every other key reaches the metamethods. `r.__b0` and `tostring(r)` reveal addresses, which is an information leak,
not a memory hole. The view is private because ctypes are unreachable from scripts ([Soundness](#soundness)); its
`identity[N]` array is never handed out.

**Rust checks a cdata's ctype before reading it (SF1).** An erased call receives a cdata as a bare pointer
(`lua_topointer`), with nothing saying what type it is. A script bug would otherwise become a memory error:
```lua
t:looking_at(enemy_pos, Vec2(0, 1))   -- up: Vec3 expected; Rust reads 12 bytes from an 8-byte cdata
world.despawn(pos)                    -- Entity expected; 8 bytes of floats read as an Entity: some other entity dies
spawn_at(t.translation)               -- Vec3 expected; the reference's cache bits read as floats
world.send_event(Damage { amount = v })   -- untyped ScriptValue: only the ctype id says what v is
```
LuaJIT keeps a ctype id in front of every cdata's payload. Rust reads it and looks it up:
```c
typedef struct GCcdata { GCRef nextgc; uint8_t marked, gct; uint16_t ctypeid; } GCcdata;   // LuaJIT internal; payload follows
```
```rust
if lua_type(l, idx) != LUA_TCDATA { return Err(..) }        // lua_topointer of a table points elsewhere
let payload = lua_topointer(l, idx) as *const u8;
let ctype_id = *(payload.sub(CTYPEID_OFFSET) as *const u16); // 6 with GC64 (x86-64, arm64), 2 without
let (type_id, is_const) = state.ctypes.get(ctype_id)?;       // per state: each native ctype and its `const` id
```
- **The table is per `lua_State`.** Ctype ids depend on declaration order, and types are imported lazily, so id 102
  can be `Vec3` in one state and `Quat` in another (reasoned).
- **`const` copies have their own id** (verified: 102 vs 111). Rust refuses one as a `&mut` argument: the write would
  land in a throwaway copy and be lost silently.
- **The offset is checked at startup.** A probe cdata's id is compared with `tonumber(ffi.typeof(probe))`, and a
  mismatch refuses to start, so a LuaJIT upgrade that moves the field fails loudly. Verified at −6 for plain,
  16-aligned and array cdata. `int64` and complex cdata, which scripts make with `1LL` and `1i` literals without
  `ffi`, aren't in the table and are rejected.
- **It can't be forged.** The header is outside every payload, and scripts can neither write outside a payload nor
  name a ctype.
- **Cost:** one load, inside a call that costs ~1 µs. C thunks don't need it: LuaJIT checks their pointer arguments'
  ctypes itself, except `nil`, which becomes NULL (D.2's `check`).

**Rust copies a reference out of its cdata, never borrows into it.** Every C to Rust call that receives a reference
cdata (`erased_get` and `erased_set` from the metamethods, `FromScript` for arguments of erased functions) works on a
copy. During such a call, Lua can hand Rust the same cdata again, and a `&mut` into its bytes must be the only live
reference to them (reasoned):
```lua
r.f = r                    -- __newindex(r, "f", r) → erased_set: the target and the value are the same cdata
r:apply(setmetatable({}, { __index = function() return r.health end }))
                           -- converting the argument runs __index → erased_get(r), nested inside the outer call
```
The copy is cheap (`Copy`). If the call refreshed the cache, it writes the whole cache back once, through the raw
pointer, as its last step, so later accesses from Lua start from the new address and the grant that came with
it:
```rust
let mut r = *(payload as *const ReflectReference);          // copy out: these bytes belong to this call
let out = erased_get(&mut r, key)?;                          // may refresh r.cache; nested calls copy out their own
write_cache(payload as *mut ReflectReference, r.cache);      // the only write into a cdata
```
A nested call may already have written a newer cache, and the outer write-back can replace it with an older one.
That's safe: the cache carries its epoch, so an outdated one fails `current` and re-resolves.

### A.3 Paths
A reference's path (`translation.x`, `items[3].count`) decides how far its cached address can reach. An address is
only valid through steps whose offset depends on the type alone:

| step | cached? | why |
|---|---|---|
| struct field, tuple field, fixed array element | yes: `address + offset` | the offset is fixed per type |
| enum payload, enum has an overlay | yes; each access checks the path's guards | the variant can change without an epoch moving |
| enum payload without an overlay, `Vec`/map entry, `Box`, `Arc` | no | the buffer, variant or pointee can change |

**A cache holds the value's own address, or nothing.** `address` is filled only when every step of the path is
stable or guarded. A path with any unstable step has `address = 0`, so it's erased: Rust walks it through reflection
on each access.
```lua
local p = t.translation   -- stable step: p.cache.address = t.cache.address + 0, no call
local c = inv.items[3]    -- unstable step: c.cache.address = 0; every access walks [3] in Rust
local q = target.Point    -- guarded step: q.cache.address = &target + payload offset; the path holds [tag == Point]
q.x = 1                   -- loads the tag: Point → store, otherwise an error (as today)
```
Why never a prefix: `type_index` names the type at the end of the whole path, and `__index`/`__newindex` trust
`address` to point at a value of that type. With the address of a stable prefix cached, an unstable tail ending in a
native type was read and written at the prefix (reasoned):
```lua
local p = path.points[3]  -- Vec<Vec3>: address = &path.points (the prefix), type_index = Vec3
p.x = 5                   -- FIELDS[VEC3].x exists, cache writable: 5.0f stored over the Vec's ptr/cap/len
```
The same happened with an enum step that has no overlay. Rust's erased path can still start its walk from a parent's
cached address internally; only what reaches Lua is all or nothing.
**Enum steps are cached with guards.** A `Vec` push can move its buffer without any epoch moving, so a `Vec` step
can't be cached. An enum's payload offset, though, is fixed per variant; only the variant can change. So the cache goes
all the way to the leaf, and the path carries **guards**: the tag (or niche pattern) each enclosing enum must have.
Every access checks them first: one load and one compare per guard, and a wrong variant is an error. The guards come
from the same `FlatField::guards` as values (B.1) and are part of the interned path. The ffi crate requires enum
payloads to be `NICHE_FREE`, and an enum isn't, so no enum sits anywhere inside another enum's payload: a path
collects one guard per enum field it passes through, never nested ones.

**The guard's id lives in the reference.** The high half of the offset word holds the interned guard's id (0: none),
so the typed path tests one word per access before checking anything:
```lua
if band(r.__b5, HI32) ~= 0 then check_guard(r) end   -- tag at (cache - offset + tag_offset) must equal the guard's
```
Measured free: a guarded path reads at 0.90 µs ×1000 against 1.03 µs unguarded, and for query rows, whose `__b5` is
the constant 0 (C), the test folds away. Assigning a variant field (`t.shape.Point = v`) changes the tag, so it's never
a typed payload store; the prototype refuses it, the design sends it erased.

**Paths are interned when bounded and counted when not (R2):**
```rust
#[repr(C, u8)] #[derive(Clone, Copy)]
pub enum PathRef {
    Static(PathId),          // `translation.x`: interned forever; bounded by the shapes of types
    Dynamic(AllocationId),   // `items[i].count`, `map["k"]`: a ParsedPath in a counted allocator slot (A.4)
}
```
Interning `items[i]` forever would leak about 150 B per distinct path, without bound for a growing `Vec` or generated
map keys. A dynamic path instead costs a retain and a finaliser per Lua reference, and only on paths that are erased
anyway. Native types (B) have no dynamic steps: they hold no `Vec` or map, and their fixed arrays are
`base + i * size`.

### A.4 Ownership
A `Copy` reference can't hold an `Arc`, so an owned value (one a script made, like `Name.new("bob")`) needs another
owner. The allocator owns it in a slot, and the reference holds a generational id:
```rust
// before: the reference owns the value
pub struct ReflectAllocationId { value: Arc<dyn AllocatedValue> }

// after: the reference holds a generational id; the allocator owns the value
#[repr(C)] #[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct AllocationId { index: u32, generation: u32 }
struct Slot { generation: u32, strong: AtomicU32, claims: SharedClaims, value: Option<Box<dyn PartialReflect>> }
```
A slot whose count reaches 0 is freed and its generation bumps, so every copy of the old id becomes an error (I5).

**Who holds a count.** Every count belongs to a holder, from the moment of allocation (R10):

| holder | retains | releases |
|---|---|---|
| a `StrongRef` (`ScriptValue::Reference`, a call's temporary) | `allocate` returns one with count 1; `Clone` | `Drop` |
| a Lua cdata with an `Owned` base or a `Dynamic` path | moved in from a `StrongRef` on push, or retained when derived (a C call) | its `ffi.gc` finaliser |

```lua
local v = Thing.new()       -- Rust allocates: a StrongRef, count 1 → pushed, the count moves to the cdata
local w = v.inner           -- derived reference, same slot → 2 (R7)
v = nil; collectgarbage()   -- release queued; applied later → 1: w keeps the value alive
w = nil; collectgarbage()   -- release queued; applied later → 0: freed, generation + 1
```
```rust
pub enum ScriptValue { .., Reference(StrongRef), .. }
pub struct StrongRef(ReflectReference);   // Clone retains, Drop releases: the Owned slot, the Dynamic path slot,
                                          // or the asset's strong handle
pub fn allocate(&mut self, value: Box<dyn PartialReflect>) -> StrongRef;   // count 1
```
- **No value is ever unowned.** An earlier draft allocated with count 0 ("floating") and freed unretained slots
  later. First a global sweep at "the end of the outermost callback" did it, which freed slots of entries still
  running, on another thread (parallel script systems) or nested inside an erased call, while Rust held their
  `get_ptr` (reasoned). Then each `EntryFrame` freed its own, which couldn't express Rust allocating outside any
  entry (a callback's payload). With `allocate` returning a `StrongRef`, a temporary is freed when its last holder
  drops, wherever that happens. Cost: one queue push per temporary, on calls that already cost ~1 µs.
- **Counts exist only where they're needed:** owned values of non-native types and dynamic paths, both erased
  already. Component, resource and query references carry no count and no finaliser, so they stay sinkable.
- **Derived references count too (R7).** `w` above holds the same slot as `v`. Without its own count,
  `Thing.new().inner` would fail or not depending on when the GC ran.
- **Assets are weak (R3).** An unloaded asset is an access error. A `StrongRef` to an asset retains a strong
  `UntypedHandle` in a counted handle table, so a stored reference keeps its asset loaded.

**Releases only enqueue.** A release pushes the id onto a lock-free queue and touches nothing else. The queue is
drained (decrements, frees at 0) when the outermost `EntryFrame` of a state drops, never a nested one: a nested
entry can run inside an erased call that holds the allocator's read guard (`get_ptr`), and draining there would wait
on that guard forever. Releases only enqueue for two reasons:
- The GC runs finalisers inside any Lua allocation, including while Rust holds `&mut ReflectAllocator` in the middle
  of a C to Rust call. A finaliser touching `slots` would alias that borrow.
- A `StrongRef` can drop on another thread while `slots` reallocates.

The queue lives in its own allocation (an `Arc`), and the finaliser gets its address, never the state's: a finaliser
can run inside `lua.create_string` while Rust holds `&mut` to the state in an erased call, so reaching the queue
through the state would alias that borrow (finding 100). The prototype's queue is a `Mutex<Vec<_>>`.

A count reaches 0 only when every holder is gone. `retain` (called when a derived reference is pushed and by
`StrongRef::clone`) takes the allocator's read lock and is never called from a finaliser.

**Owned values are never cached (R11).** References to owned values carry no address (A.6), so every access walks
from the slot, and a whole-value replacement may put a new `Box` in it.

**Native values aren't allocations (R1).** `Vec3(1, 2, 3)` is a by-value cdata owned by the Lua GC: no slot, no
count, sunk inside traces. When Rust needs one:
- a C thunk gets its fields, or a pointer to a per-wrapper copy (D);
- an erased call copies it into a temporary slot held by a `StrongRef` for the call, and writes it back afterwards
  for `&mut`. Dropping the `StrongRef` releases the slot, unless the call kept a clone (returned it, stored it).

**Returning values to Lua.** The Lua C API can't create cdata. Rust pushes references through `push_ref`, a prelude
closure that builds a `REF_CT` from bytes, and attaches the finaliser when the reference is counted; the
`StrongRef`'s count moves into the cdata (`ManuallyDrop`), with no retain. Rust holds `push_ref` as a registry
reference, never reachable from scripts (SF3).
An erased function that returns a native value instead gets an **output slot** from its generated wrapper:
```lua
-- before: Rust allocated a slot and returned a reference to it
-- after:
local function spawn_point(name)        -- spawn_point(name: String) -> Vec3, erased
  local out = Vec3()                    -- cost: a GC allocation (out escapes into the call)
  rust_fn(out, name)                    -- C to Rust call; Rust writes through lua_topointer(l, 1)
  return out
end
```
- There's one output slot per native value in the return; numbers and strings are pushed as usual, references by
  `push_ref`.
- `rust_fn` is only reachable through the wrapper's upvalue. A script that could call it with a string would make Rust
  write into the string.
- A return type known only at runtime (a reflected function returning a `ScriptValue` that turns out to be native)
  has no generated slot. Rust writes it into a per-state `RET` buffer, and the wrapper `ffi.copy`s it out. The erased
  function writes `RET` as its very last step: its body can run script code (an observer) that makes erased calls of
  its own, which use the same `RET`.
- A startup check reads a known `Vec3` through `lua_topointer`. LuaJIT 2.0 returned the object header instead of the
  payload.

### A.5 Reads
A reference now has two tiers. Native fields are read as memory; everything else goes erased, as today. The
`__index` metamethod picks per field:
```lua
-- runtime code uses only locals captured in the prelude (Soundness): cast, istype, band, error
local function typed_get(r, field)          -- the fast path: r is current
  check_guards(r, field)                    -- per guard: 1 load + 1 compare; wrong variant is an error
  if field.reference then                   -- a native struct field: a child reference
    return (child(r, field))                -- cost: none once sunk; counted if the parent is (R7);
                                            -- copies base and cache, adds the offset, appends the field's guards
  end
  return cast(field.ptr_ct, r.__b0 + field.offset)[0]   -- cost: 1 load
end
mt.__index = function(r, k)
  if not istype(REF_CT, r) then error("not a reference") end   -- folds away in traces
  local field = FIELDS[type_index_of(r)][k] -- { offset, ptr_ct, reference, guards }; folds when k is a constant
  if field == nil then return (erased_get(r, k)) end   -- not native: C to Rust call, as today
  if current(r) then return (typed_get(r, field)) end
  refresh(r)                                -- stale: C to Rust call that only resolves and rewrites the cache
  if current(r) then return (typed_get(r, field)) end   -- once: never back to refresh
  return (erased_get(r, k))                 -- address 0: a base or path that is never read typed (A.6)
end
```
```rust
fn refresh(r: &mut ReflectReference /* a copy out of the cdata (A.2) */) {
    // claim as erased_get does (write checks first, A.6), resolve, release; write_cache(payload, r.cache)
}
fn erased_get(r: &mut ReflectReference, key: ScriptValue) -> Result<ScriptValue, InteropError> {
    // claim as today; start from r.cache.address if current, else resolve fully and refresh r.cache;
    // walk the rest of the path; into_script_erased
}
```
- **`FIELDS`** is built at startup from `flat_fields` (B.1). Each path prefix (`translation`, `x_axis`) is an entry
  with `reference = true`; each scalar leaf has an offset and a pointer ctype. Every `type_index` has a table, empty
  for non-native types, so their fields fall through to `erased_get` rather than indexing `nil`.
- **The `istype` check** guards the cast: a runtime function that casts its argument to a view must know it's a
  reference ([Soundness](#soundness)). Inside a trace the type is known and the check disappears.
- **A stale reference never fails.** `refresh` re-resolves it and rewrites its cache, then the same fast path runs.
  It's the resolve `erased_get` already does, without walking the path or converting a value, so a native field
  read after a structural change costs one C to Rust call and not an erased access (measured: 225 ns against
  today's 1.03 µs). It's tried once: a cache that is still not current goes erased rather than loop.
- **Caches are filled lazily, on first access (R6).** Query rows and callback arguments arrive already filled,
  because Rust resolved them anyway.

### A.6 Writes: write-through (D2)
The rule for what a script gets back from a read, and therefore where its writes go:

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
So `t.translation.x = 5` writes the component, as it does today, and hoisting a sub-reference into a local doesn't
change what a store means. Values are covered in B.1.

```lua
mt.__newindex = function(r, k, x)
  if not istype(REF_CT, r) then error("not a reference") end
  local field = FIELDS[type_index_of(r)][k]
  if field ~= nil and istype(REF_CT, x) then
    x = value_of(x, field)                                          -- first: may be a C to Rust call
  end
  if field ~= nil and not writable(r) then refresh(r) end           -- once, as in A.5; nothing runs after it
  if field == nil or not writable(r) then
    erased_set(r, k, x); return                                     -- C to Rust call: claims, checks, refreshes
  end
  check_guards(r, field)
  field.store(r.__b0 + field.offset, x)                             -- generated from flat_fields, leaf by leaf (B.1)
  cast(TICK_PTR, r.__b1)[0] = THIS_RUN[0]                           -- cost: 1 store; keeps Changed<T> working
end
```
**A reference on the right-hand side is resolved first.** In `other.translation = t.translation`, `x` is a reference.
`value_of` checks that its `type_index` matches the field's type, so an `Entity` field can't receive float bits, and
checks its guards. Then it loads the value if `x` is `current`, or reads it erased (a C to Rust call) otherwise; an
asset or owned `x` has no address, so it's always read erased. It runs before the
`current` check because a C to Rust call can run anything, including a despawn: between `current` and the store there
must be no Rust and no script code.

Why a typed store is sound:
- **Stale addresses (I1):** `writable` runs right before every store; a stale cache is refreshed once, and goes
  through `erased_set` if it's still not writable. `refresh` is the last C to Rust call before the store.
- **Claims:** only a resolve that took the claim fills a cache, and the cache dies with the callback (its epoch).
  Rust code that borrows the value and calls back into Lua opens an entry with a fresh epoch, so the reference re-resolves, re-claims,
  and fails if the access conflicts.
- **Aliasing (I2):** a typed store happens in Lua. Rust borrows world memory only inside C calls and C to Rust calls,
  while Lua is suspended, so the store never overlaps a Rust borrow.
- **Bit validity (I4):** every store is generated leaf by leaf from `flat_fields`, so each byte of world memory is
  accessed from Lua through exactly one scalar type (B.1, L5). Fields that could break validity are `const` (B.2):
  a store into one requires `istype(field.ct, x)`, a value only a validating constructor makes.
- **Change ticks:** every typed store writes through `changed_tick`, which is non-zero exactly when the store is
  permitted. Open: whether Bevy's column summary tick also needs it.

**The cache is the grant (F1).** A resolve fills only what it proved. Everything else goes erased, where Rust checks
as today, so a new kind of base is erased by default, never typed by mistake:

| base | `address` filled (typed reads) | `changed_tick` filled (typed stores) |
|---|---|---|
| component, resource, the system may write it here | yes | yes, unless the component is immutable |
| component, resource, read access only (`query(&T)`, a read-only system, a live Rust borrow) | yes | no |
| any base, path with an unstable step (A.3) | no | no |
| owned value | no | no |
| asset | no | no |

**A resolve grants what the system's access allows, not what the triggering access needed.** Every resolve of a
component or resource first tries today's two write checks, and falls back to read:
```rust
let write = guard.claim_write_access(component_id)                  // AccessMap subset: declared write access,
    && guard.check_archetype_access(entity, component_id, true).is_ok();   // no live claim; ArchetypeFilter
if !write { guard.claim_read_access(component_id) || return Err(..) }
// address filled either way; changed_tick only if `write` and the component is mutable; claims released before return
```
This covers every entry, not only script systems. Callbacks run under `WorldAccessGuard::new_exclusive`: an
`AccessMap` with no subset and no `ArchetypeFilter`, so both checks pass unless a claim is live (Rust holding a
borrow while it runs a nested callback), and then the resolve falls back to read. A non-exclusive script system's
guard has the system's declared subset and filter, so its references are writable exactly where its queries write.
Claims are released before the resolve returns (I2) either way, so this holds nothing longer than today. Without it,
a reference whose first access was a read never became writable, because each child copies its parent's cache:
```lua
local t = world.get_component(e, Transform)
local y = t.translation.y          -- read resolve of t: changed_tick = 0
for i = 1, 100 do
  t.translation.y = i              -- a new child from t's tick-less cache → erased_set re-checks for write and
end                                -- upgrades the child, which is dropped: every store is a C to Rust call
```

- **Immutable components** (`ChildOf`) never get a tick pointer, as `reflect_mut` refuses them today.
- **Owned values are erased (R11).** Two parallel script systems can hold the same `StrongRef`, and the scheduler
  doesn't know about slots. An unclaimed typed store, or even an unclaimed typed load on one thread against a claimed
  erased write on another, is a data race (reasoned). Erased accesses claim the slot.
- **Assets are erased.** `Assets::add` reallocates storage behind a resource write claim BMS can't hook, so a cached
  asset address can point at freed storage with every epoch current; Rust's erased path also starts from a cached
  address, so it must never be filled. Typed stores would also skip `AssetEvent::Modified`.

**Why the grant lives in the cache, not in separate flags.** Rust writes back only the cache (A.2). With separate
flags in the cdata, a reference kept across callbacks kept a write grant its later cache didn't have (reasoned):
```lua
local t = world.get_component(e, Health)   -- kept in a global
function a() t.current = 1 end             -- write resolve: flags READ | WRITE
function b() local x = t.current           -- stale → read resolve: cache current, changed_tick = 0
             t.current = 2 end             -- flags still say WRITE: a store with no write claim, then a tick store to NULL
```
With the cache as the grant, `b`'s read resolve leaves `changed_tick = 0`, `writable` fails, and the store goes
erased, which claims for writing.

What `get_component(e, T).x = new(V).x` costs, by type of `x`:

| `x` | right-hand side | left-hand side |
|---|---|---|
| `f32` | 1 load → a Lua number | 1 store + tick |
| `Vec3` (native) | a reference to the field | 3 leaf stores + tick |
| `String` (not native) | erased: `ScriptValue::Reference` | erased: `from_script_erased` clones it, then `try_apply` |
| any, left-hand side stale | as above | `erased_set` re-resolves, then stores |

### A.7 How references cross
References reach Lua in four ways, each with its cache in a different state:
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
| 3. walking | `push_path` from the parent | parent + offset; empty after an unstable step |
| 4. callback arguments | Rust, which just resolved them | filled |
| Lua → Rust | `FromScript` | whatever Lua holds; Rust skips the world lookup when it's current, never the claim |

**`FromScript` skips the lookup, never the claim.** Lua's cache outlives the claim that filled it (I2). Without a
fresh claim, `f(&mut t.translation, &t.translation)` would hand Rust two aliasing references. `FromScript` copies the
reference out of the cdata and writes a refreshed cache back once at the end (A.2).

`bms.world` is a `ScriptValue::Type`, not a reference.

### A.8 Deferred
- **R8:** carry native arguments of erased calls as bytes in a `ScriptValue::Plain` variant instead of temporary slots.
  Waits for a microbench (`insert_component` with a native value) showing the slot matters.
- **R9:** superseded: the ctype id read (SF1, A.2) is needed for soundness, with or without R8.

---

## B. Native types

**Builds on:** A's reference, which gives Lua an address and a `type_index`. **Solves:** which types Lua may read and
write at that address as plain memory, and how, without ever writing an invalid value (I4) or handing scripts a
pointer (I3). The same layouts make native values themselves cheap:
```lua
-- before: Vec3 is a userdata reference into an allocator slot
local v = Vec3.new(1, 2, 3)   -- C to Rust call + slot allocation
v.x = 5                       -- C to Rust call
-- after: Vec3 is a C struct
local v = Vec3.new(1, 2, 3)   -- sunk inside a trace: no allocation, no call
v.x = 5                       -- 1 store
```
Only explicitly registered types get a C layout (L2); nothing is inferred or measured from a running program. The
layout comes from the ffi crate: `unsafe_c_overlay!` generates a `#[repr(C)]` mirror that is checked against the Rust
type at compile time, and `FfiField` describes what C may do with it. A native type is `Copy`, has no `Drop` and has
no pointer fields.

### B.1 Scalar-only ctypes
A C struct with arrays or nested structs is unsafe to hand to scripts as is. These two behaviours run before any
metamethod and can't be turned off:
```lua
(m.data + 8)[0] = 1         -- an array field: pointer arithmetic, a write past the struct
local a = Pair().a          -- a nested struct field: a `struct V3 &` into the parent, which doesn't keep it alive
collectgarbage(); a.x = 5   -- writes freed memory (verified: reads back other objects' values)
```
So the ctype scripts see has only scalar fields. The ffi crate describes each overlay as its scalar leaves (L3), and
the LuaJIT crate declares the public ctype from them:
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
| `Mat3`, `Affine3A`, `Transform` (nested) | flattened: `{ float x_axis_x, ..., z_axis_z; }` | `__index`: `m.x_axis` builds a `const` copy |
| enum overlays (`Option<Vec3>`) | `const` scalars over the whole layout | `__index`/`__newindex` check the leaf's guards |
| types with `[T; N]` fields | flattened: `data_0 .. data_N` | `m.data` builds a `const` copy of a scalar-only `{ _0 .. _N }` ctype |

**Array fields.** `m.data` returns a `const` copy whose ctype has scalar fields `_0 .. _N`, and whose `__index` maps
`[i]` through a name table (`NAMES[i]`; `nil` for any other key, an error). Two simpler options are holes: an array
cdata allows pointer arithmetic even when `const`, and implementing `[i]` as `cast(ptr, a)[i]` reads `a[1e5]`
(verified).

**Nested reads of values are `const` copies (L4).**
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
- A mutable copy would silently drop `m.x_axis.x = 5`; a `const` one turns it into an error.
- Write-through views of values would need a Lua table holding the parent, and LuaJIT never sinks a value stored into
  anything ([`lj_opt_sink.c`](https://github.com/LuaJIT/LuaJIT/blob/v2.1/src/lj_opt_sink.c#L98-L100)): measured
  35 ns vs 0.9 ns per nested read when the parent is made in the loop.
- References are unaffected: `t.translation.x = 5` writes through (A.6).
- The `const` copy keeps the metatable, so methods, arithmetic and `ffi.istype(Vec3, c)` work (verified).

**Every native type gets a generated `__eq`.** Without one, `==` on struct cdata compares addresses, so two copies of
one `Entity` are unequal (verified) and `if e == target` silently fails. The `__eq` is generated from `flat_fields`,
or uses Rust's `PartialEq` where it differs (floats). It returns false for any operand that isn't the same type:
LuaJIT calls it for `v == nil` too, and a naive one raises (verified). Table keys stay by identity, as with today's
userdata.

**Enum overlays.** Leaves of different variants overlap, which a C struct can't express; the guard table can. A
payload store requires the tag to match. The variant changes only by storing a whole value built by a constructor.

**Every store into world memory is leaf by leaf (L5).** The generator emits one `store` per field from
`flat_fields`, each leaf through its own scalar type. There's no struct copy and no copy through a mutable view:
```lua
FIELDS[TRANSFORM].translation.store = function(at, x)   -- generated; x: a Vec3 value or const copy
  x = check(VEC3_CT, x)                                  -- shared guard (D.2)
  cast(F32P, at + 0)[0] = x.x; cast(F32P, at + 4)[0] = x.y; cast(F32P, at + 8)[0] = x.z
end
FIELDS[TARGET].shape.store = function(at, x)            -- enum: the new variant's leaves, then its tag
  x = check(SHAPE_CT, x)
  local tag = x.__tag                                    -- via the guard table's tag leaf
  if tag == SHAPE_A then cast(F32P, at + 4)[0] = x.A_0 else cast(U8P, at + 4)[0] = x.B_0 end
  cast(U8P, at + 0)[0] = tag                             -- last, as the ffi crate's contract writes it
end
```
Why leaf stores. LuaJIT forwards a load from an earlier store when it can prove they don't alias, and it assumes
accesses of a different IR type through a different base never alias. When a whole-value store typed the tag bytes as
`uint32_t` and the guard loaded them as `uint8_t`, `b.shape = B(..)` followed by `a.shape.A[0] = 1.1` (two
references to one component) used the stale tag: 100 payload stores under the wrong variant with the JIT, 0 in the
interpreter (verified). Two properties make forwarding safe:
- **Each tag is accessed through one scalar type everywhere**: guards load it and stores write it with the same IR
  type, so a guard always sees the latest tag store.
- **A variant switch writes every leaf of the new variant**, through each leaf's own type, then the tag. Payload bytes
  of different variants overlap with different types, but a payload leaf is read only after its guard matched, and
  the tag store that guard saw came with stores of that variant's leaves, which forwarding sees too.

`const` fields (`Dir3`, niches) are written by the same generated store, which casts to the mutable leaf type. The
`istype` check in `check` is what limits it to values from validating constructors.

**Access plans (L8).** Core compiles each native type's `flat_fields` into plans once; the prelude only prints them
as Lua text:
```rust
pub enum Op {
    Guard { offset: usize, ty: Scalar, expect: u64 },   // tag (or niche) bytes as the tag's one scalar type
    Load  { offset: usize, ty: Scalar },
    Store { offset: usize, ty: Scalar },
}
pub struct AccessPlan { pub read: Vec<Op>, pub store: Vec<VariantPlan> }
pub struct VariantPlan { pub leaves: Vec<Op>, pub tag: Option<Op> }   // every leaf, then the tag store
```
- `FIELDS` stores, `value_of`, `store_self`, thunk argument flattening (D.1), constructors and `__eq` are all printed
  from plans, so no generator restates the leaf rules.
- A Rust test checks both properties above for every registered type: each tag offset has one `Scalar` across all
  plans, and each variant plan stores all its leaves, then the tag. Under Miri it can also apply plans to bytes and
  compare the result with reflection.
- From flat fields to printed Lua, step by step: [05 Access plans](05_access_plans.md).

### B.2 What scripts may do
What scripts may do with a native type follows from its `FfiField` alone, with no extra marker trait (L1):

| `FfiField` | example | stores from Lua | constructed by scripts through |
|---|---|---|---|
| `NICHE_FREE`, not `C_READ_ONLY` | `f32`, `Vec3`, `Quat` | yes | the generated `Vec3.new(1, 2, 3)` (LAD), or the `Vec3(1, 2, 3)` shorthand |
| `C_READ_ONLY` | `NonZeroU32`, `Dir3` (`#[read_only]`) | no: the fields are `const` | a Rust constructor (C thunk) or a validating native constructor |
| has niches | `bool`, `Entity` | `bool` only: LuaJIT stores 0 or 1; niche fields (`NonZero`, `Entity`'s row) are `const` | a Rust constructor |
| enum overlay, `#[tag]` variant | `Option<Vec3>::Some`, `EulerRot::XYZ` | payload only, with the matching guards (B.1) | a generated variant constructor (L7) |
| enum overlay, `#[untagged]` niche variant | | payload only, with the matching guards | a Rust constructor |

`char` isn't an `FfiField`: a `uint32_t` store could make a surrogate, which isn't a valid `char`.

**Scripts never hold a ctype object (L6).** A held ctype object defeats every check the runtime can make cheaply:
`istype(Vec3, Vec3)` is true for it (`ffi.typeof(ct)` is `ct`), it casts to a pointer equal to its ctype id, and
`Vec3(Vec3)` builds a value with `x = 102` (verified). The only check that rejects it, `rawequal`, stops the trace. So
scripts get constructor functions instead, and `check` (D.2) needs no case for ctype objects. The constructor is the
LAD-declared `Vec3.new`, generated with the ctype as an upvalue; `__call` on the type table is a shorthand used in
this document's samples, not part of the LAD:
```lua
-- generated per NICHE_FREE type; VEC3_CT and METHODS stay upvalues
METHODS.new = function(x, y, z) return VEC3_CT(x or 0, y or 0, z or 0) end       -- typed and documented in the LAD
ns.Vec3 = setmetatable(copy(METHODS), { __call = function(_, ...) return METHODS.new(...) end })   -- scripts' copy
local v = Vec3.new(1, 2, 3)   -- same speed as the raw ctype (measured, 0 bytes/iter):
local w = Vec3(1, 2, 3)       -- Vec3.new 2.11–2.16, __call 2.11–2.12, raw ctype 2.07–2.10 ns/iter
```
**The metatype's method table is private.** `v:normalize()` looks up `METHODS` through the ctype's `__index`; scripts
get `ns.Vec3`, a copy. If they shared one table, a script patching `Vec3.normalize` would change what
`v:normalize()` does everywhere, including inside native bodies and validating constructors that call it (a bug, not
UB). Patching the copy changes only that context's `Vec3.normalize(v)` calls, like any module table (SF3).
**Tagged enum variants get generated constructors too (L7).** The ffi crate requires every tagged variant's payload
to be `NICHE_FREE`, so any payload `check` accepts is valid, and the tag is a constant:
```lua
-- generated per tagged variant; OPT_VEC3_CT stays an upvalue; names follow the LAD's variant declarations
ns.Some     = function(v) v = check(VEC3_CT, v); return OPT_VEC3_CT(TAG_SOME, v.x, v.y, v.z) end   -- sunk, no call
ns.EulerRot = { XYZ = CONST_EULER_CT(TAG_XYZ), --[[ ... ]] }                                    -- unit variants
```
Unit variants are shared constants, so they're built with the `const` ctype. A mutable one passed as `&mut` to an
erased call would be written back after the call, changing `EulerRot.XYZ` for the whole context; `read_cdata`
refuses a `const` cdata as `&mut` (A.2).
Only `#[untagged]` niche variants, whose "tag" is an invalid pattern in another field, still need a Rust constructor.

Other types with invalid bit patterns get no generated constructor at all:
```lua
d.x = 5                             -- Dir3: LuaJIT error "attempt to write to constant location"
local d = Dir3C(0, 0, 5)            -- not exposed: const blocks stores, not initialisation (a non-unit Dir3)
local n = ffi.new("NonZeroU32C")    -- not exposed: zero-filled, an invalid value
```
- Generated wrappers (A.4 output slots, D.2) still initialise any overlay from bytes Rust wrote, which are valid.
- `Dir3`'s unit length is a library invariant (`Dir3::new_unchecked` is safe): breaking it is a bug, not UB. `const`
  is what protects validity invariants (`NonZero`, `Entity`'s row).
- Open: how native constructors check library invariants such as `Dir3`'s unit length.

---

## C. Batched iteration

**Builds on:** A's references, whose cache can arrive pre-filled, and B's layouts, which make a row's component
readable as memory. **Solves:** steps 3–4 of the walkthrough. A query loop must produce a reference per row without a call per row,
and must never read a column after the world moved it.
Today's query path next to the new one: [04 Batched iteration](04_batched_iteration.md).
```lua
-- before: Rust builds a Lua table of results, one userdata per component
for _, result in pairs(world.query():component(Transform):component(Velocity):build()) do
  local t, v = result:components()[1], result:components()[2]   -- C to Rust calls, allocations
end
-- after: Rust fills one batch per table; Lua makes references
for e, t, v in query(Transform, Velocity) do ... end
```
Rust fills a batch with one C call per table or archetype. Every batch has one shape: a pointer per row per term, so
storage type, filters and change ticks are all handled in core, and Lua does no row arithmetic (C2):
```rust
#[repr(C)] struct Batch {
    epoch: u64,                          // the state's epoch when filled
    len: u32, entities: *const Entity, terms: [TermSlot; 0],
}
#[repr(C)] struct TermSlot {
    addresses: *const *mut u8,           // one per row; null entry: absent Option<&T>
    ticks: *const *mut Tick,             // one per row; null array: read-only term (F1)
    template: ReflectReference,          // base and type_index, prepared by Rust
}
```
The iterator turns each row into a reference. `query` returns a step function, printed once per term count, and a
state cdata holding the position; the generic `for` passes the state back on every row:
```lua
-- state: QueryIter<n> { const uint64_t __s0 .. __s3 }, read through a private QueryIterView { batch, row, epoch, query }
local function step(s)                                     -- one per term count n, never a closure per call
  if not istype(QITER_N, s) then error("not a query iterator") end   -- folds away in traces
  local v = cast(QVIEW, s)                                  -- s is long-lived: not sunk anyway
  if v.batch == nil then return nil end
  if EPOCH[0] ~= v.epoch then                               -- before any read of the batch: it may be freed; SF2
    error("query iterator used after a structural change or outside its callback: use commands")
  end
  local batch, row = v.batch, v.row + 1
  if row >= batch.len then return nil end                   -- (moving to the next batch omitted)
  v.row = row
  -- per term:
  local at = term.addresses[row]
  if at == nil then return ENTITY_CT(batch.entities[row]), nil end   -- absent Option<&T>
  local t = term.template
  local r = REF_CT(cast(UPTR, at),                          -- one constructor call: sunk (JIT rule)
                   term.ticks == nil and 0 or cast(UPTR, term.ticks[row]),
                   v.epoch,                                 -- unset, every row would go erased
                   t.__b3, --[[ t's identity words, the entity word replaced by ]] batch.entities[row])
  return ENTITY_CT(batch.entities[row]), r --[[, ...]]      -- a copy, never `Entity &` into the buffer
end
local function query(...) return step_for(n), start(compile(...), n), nil end
```
Each line guards against a specific failure:
- **A structural change in the loop body is an error (SF2).** `world.spawn`, `world.despawn` and, with one epoch,
  `insert_resource` can reallocate the columns and the entity list the batch points into. The iterator errors on the
  next row rather than read them. That's cheaper than snapshotting entities to continue, and mirrors Bevy, where a
  `Query` can't spawn either. Scripts use `commands` instead (U10).
- **Read-only terms get no tick pointers.** For `&T`, or an immutable component, `ticks` is null and `changed_tick`
  stays 0, so rows are readable but every store goes erased, where the missing write claim is an error (F1).
- **`compile` claims, the fill doesn't.** The fill is a C call and can't raise, so each term's mode (write, read, or
  the claim error) is decided by `compile`, a C to Rust call, once per `query()`, and released at once like any
  resolve. The fill applies only the `ArchetypeFilter`, per archetype: a write term the filter lets only read is
  filled read-only. An archetype the query matches but the filter doesn't let a term be read on fails `compile`,
  before any row runs: all or nothing, for one archetype scan per `query()`. Archetypes can't change until the
  fill (a structural change fails the iterator first), so the fill never meets one.
- **A row's `__b5` is a literal `0`.** A query term is a component's root: offset 0, no guard. Built from the
  constant, the trace folds every access's guard test (A.3) away; loaded from the batch template, it was one more
  live value per term, and S1's side traces ran out of registers (finding 98).
- **The epoch is checked first, and copied into the state.** Batch buffers belong to the `EntryFrame` that made them
  and drop with it. An iterator stored in a global or a coroutine and resumed in a later callback must not read the
  buffer, not even `batch.len` or `batch.epoch` to find out whether it was freed. So the epoch is copied while the
  buffer is known to be alive, and compared before touching it. One check covers both a finished callback and a
  structural change, so they share one error.
- **Each iterator owns its buffer.** A query nested in another query's body doesn't overwrite the outer batch, and a
  nested entry frees only its own buffers.
- **The position lives in a state scripts can't write or forge.** Scripts can call the step function directly with
  any arguments. An iterator that took its row from a plain number read `column[-1e6]` when called as
  `iter(nil, -1e6)` (verified: a segfault). The state's public fields are `const` scalars (as in A.2), and only
  `query` makes one.
- **The state's ctype carries the term count.** Step `n` reads terms `0..n-1`, so `step3(s1)`, with a one-term
  query's state, would read past the batch's terms. Each count has its own ctype (`QueryIter1` .. `QueryIterN`), and
  `istype` rejects the mismatch.
- **Not a closure per call.** A fresh iterator closure per `query` call made every later callback's rows leave the
  compiled loop (68 bytes per row, [JIT rule](#jit-rule)).
- **Absent terms are `nil`.** A null address would otherwise build a reference that loads from address 0.
- **Entities are returned as copies.** Indexing a pointer gives an `Entity &` into the batch buffer; kept in a global,
  it read freed memory in the next frame (verified). `ENTITY_CT(...)` is a copy and is sunk.
- **Pointers are cast before being stored.** LuaJIT won't store a pointer into a `uintptr_t` field ("cannot convert
  'unsigned char *' to 'uint64_t'", verified), hence `cast(UPTR, ...)`.

**A term the body doesn't read costs an allocation per row.** In a generic `for`, LuaJIT carries the previous row's
loop variables around the loop. A carried allocation is sunk only if everything stored into it is loop-invariant or
carried too ([`lj_opt_sink.c`](https://github.com/LuaJIT/LuaJIT/blob/v2.1/src/lj_opt_sink.c#L51-L60)), and a row's
address isn't. A reference the body reads through `__index` is sunk anyway; one it never reads, or only assigns to,
is allocated (measured: 64 bytes per such term per row, under 1 byte for a term that is read):
```lua
for e, t, b in query(Transform, Bouncy) do            -- b read only on a bounce: 64 bytes per row
  if hit(t) then t.v = t.v * b.restitution end
end
for e, t in query(Transform, with = { Bouncy }) do   -- query only what the loop reads
  if hit(t) then t.v = t.v * get_component(e, Bouncy).restitution end   -- one refresh per bounce
end
```
What was tried instead, and why it isn't the answer:
- **A `while` loop with the row variables declared in its body** allocates nothing, because body locals are dead at
  the back-edge. It works but is a pattern scripts would have to know.
- **An `each(query, function(e, t, b) ... end)` helper** allocates nothing for small bodies, but on S1's body its
  side traces couldn't be assembled (the register rule in [JIT rule](#jit-rule)): integrate went from 3.4–4.6 ms to
  14.6 ms at 10000 entities, and in some runs it was fast.
- **Marking the `for` slots dead at `ITERC` in LuaJIT's snapshot analysis** didn't change it; the cause is elsewhere in
  LuaJIT and open.

So scripts query only what the loop reads, and the cost of an unread term is documented, not hidden.

Why one shape (C2): an earlier design passed column bases and indexed them in Lua, with separate branches for dense
tables, archetype batches (`rows`) and sparse sets. Each branch had its own bug (findings 35, 36, 45, 62). Per-row
pointers cost 16 bytes per row per term and a fill loop in Rust; in the prototype the whole S1 frame, fill
included, is 0.34 ms at 1000 entities ([Evidence](#evidence)).

Further:
- `Changed`/`Added` and other filters run in core at fill time: rows that don't match aren't in the batch (U5).
- Scripts get only the iterator, never the columns: raw arrays would allow unguarded out-of-bounds access (C1).
- Iterating `Children` (`for child in children(e)`) and the events a callback reads (`for ev in events(Damaged)`) use
  the same batch buffers and iterator checks internally.

---

## D. C thunks

**Builds on:** B's native types, whose values can be passed to C as numbers and pointers. **Solves:** calling a
registered Rust function on native values (`a:length()`, `a + b`) without a C to Rust call, which would end the trace
inside the hottest maths.

A C thunk is generated only for functions marked `thunk`, whose arguments and return value are native types and which
touch no world (D5). Its prototype is typed, generated from each argument's `CType` (D1). The runtime's own C functions
(retain and release, epochs, batch fill) stay internal; a public C API is added only where it simplifies the code or
moves logic into core (D3).
```rust
#[script_bindings(thunk)]        // asserts: no world access at all; checked by the macro (no world parameter)
fn length(a: Vec3) -> f32 { a.length() }
```
**Why thunks must be world-free.** If thunks were generated for every all-native signature, `world.despawn(e)` would
qualify, and despawn runs hooks and observers, i.e. script callbacks. Those would re-enter the `lua_State` from inside
an FFI call, possibly on a trace, reuse the wrapper's `SCRATCH`, and let a Lua error unwind through Rust frames.
Calling `lua_pcall` on the same state from an FFI call segfaults, JIT on and off (verified). A world-free thunk gets no
`lua_State` and needs no world or context, so it needs no thread-local either. `get_component` and other world
functions stay erased (U2).

### D.1 Why arguments are flattened
The obvious signature passes structs by pointer and writes the result through an output pointer:
```c
int bms_vec3_scale(const Vec3C* a, float s, Vec3C* out);
```
```lua
Vec3.scale = function(a, s)
  local out = Vec3()                   -- cost: a GC allocation (its pointer escapes)
  C.bms_vec3_scale(a, s, out)          -- cost: ~20 ns; a sunk `a` is materialised to pass its pointer
  return out
end
```
Every pointer passed to a C call stops its cdata from being sunk (JIT rule), so this allocates on every call. Passing
fields as numbers and writing the result into one buffer per wrapper keeps everything sunk:
```c
int bms_vec3_scale(float a_x, float a_y, float a_z, float s, Vec3C* scratch);
```
Micro benchmark, LuaJIT 2.1 as vendored by `luajit-src`, x86-64, 2·10⁷ iterations of:
```lua
local v = scale(scale(base, i * 1e-7), 0.5)   -- two chained calls; the first result feeds the second
sum = sum + v.x + v.y + v.z
```
| variant | ns/iter | bytes allocated/iter |
|---|---|---|
| generic `int (*)(void** args, void* out)`, new `out` | 41.5 | 56 |
| structs by pointer, new `out` | 39.6 | 56 |
| flattened arguments, result scratch | 4.3 | 0 |
| native body (E) | 2.3 | 0 |

The cost was the allocation, not the ABI. IR dumps show the flattened variant's allocations sunk and the pointer
variant's not.

### D.2 Thunks see only Lua-owned memory
A thunk never receives a pointer into the world (D6). Every argument reaches it as flattened scalars or as a pointer
to a per-wrapper scratch; a reference argument is read through `value_of` first, and a `&mut` reference argument is
written back through the same store path as `__newindex`:
```lua
local SCRATCH = Vec3()                            -- allocated once per wrapper; only an upvalue
Vec3.scale = function(a, s)
  a = check(VEC3_CT, a)                           -- a value, or a reference to a Vec3 (D4)
  local st = C.bms_vec3_scale(a.x, a.y, a.z, s, SCRATCH)   -- a reference's fields: typed loads, or erased if stale
  if st ~= C_DONE then raise(st) end
  return Vec3(SCRATCH)                            -- copy from loads: sunk
end

local function rotate_x(r, angle)                 -- &mut self; r may be a reference into a Transform
  r = check_mut(QUAT_CT, r)                       -- refuses a const copy: the write would be lost
  local st = C.bms_quat_rotate_x(r.x, r.y, r.z, r.w, angle, SCRATCH_Q)
  if st ~= C_DONE then raise(st) end
  store_self(r, SCRATCH_Q)                        -- a value: leaf stores; a reference: __newindex's path
end                                               -- (writable, guards, leaf stores, tick), or erased_set
```
What this buys:
- **No aliasing.** Every pointer a thunk gets is its own scratch, so two arguments never point at the same bytes, and
  `a:add_assign(a)` needs no special case. A thunk gets no `&` and `&mut` to the same memory, and no pointer a script
  could also be writing.
- **No world rules in wrappers.** Reading a reference argument is a typed read (`current`, guards) or an erased one;
  writing one back is a typed store (`writable`, guards, leaf stores, tick) or an erased one. The wrapper adds nothing
  of its own.
- **Reusing `SCRATCH` is safe** because a C thunk touches no world, so it never runs Lua code, and nothing re-enters
  the wrapper before the copy.
- **Flattening is generated from `flat_fields` (B.1).** Types with more leaves than a C call takes, and enum overlays,
  are copied into a per-wrapper argument scratch by leaf loads and passed by pointer; `&mut` arguments go through a
  scratch and are stored back.

Cost of `&mut self` on a reference, measured with a `Quat` rotation into a Transform-sized column (2·10⁷ calls, 0
bytes allocated in each case):

| variant | ns/call |
|---|---|
| a pointer into the world (an earlier draft) | 4.8–5.4 |
| leaves into a Lua-owned value, pointer call, leaves back | 11.4–12.3 |
| leaves as arguments, result scratch, leaves back (D6) | 6.4–6.8 |

About 1.5 ns per call buys the removal of every world rule from the wrappers. Passing a pointer to a Lua value acts
as a barrier around the call, hence the middle row.

What every wrapper still must do:
- **Guard every argument with `check` (D4)**, `check_mut` for `&mut`. Flattened arguments are duck-typed: a `Quat`
  has `x, y, z` too, so `Vec3.scale(q, 2)` would compute garbage silently, and `nil` passed where a pointer is
  expected becomes NULL (verified: a segfault). `check_mut` also refuses a `const` copy (B.1): LuaJIT passes a
  `const V3` cdata to a `V3*` parameter without complaint (verified), and the write would be lost.
  ```lua
  local function check(ct, a)   -- a value of ct (const or not), or a reference whose target is ct's type
    if istype(ct, a) then return a end           -- false for nil (verified)
    if istype(REF_CT, a) and type_index_of(a) == INDEX_OF[ct] then return a end
    error("bad argument")
  end
  ```
  The guard folds away in traces: measured 2.80 vs 2.84 ns/iter. It never tests `a ~= nil`: with an `__eq`
  metamethod (B.1), comparing a cdata with `nil` calls `__eq(a, nil)` (verified). And it needs no case for ctype
  objects, which scripts never hold (L6, B.2).
- **Raise on any status other than `C_DONE` before reading a result**, so a half-written or zeroed scratch (an
  invalid `Dir3`) never reaches a script or the world.
- **Every `extern "C"` function Lua calls catches panics:** thunks, `bms_retain_ref`, `bms_release_ref` as a
  finaliser, the epoch getters. Unwinding into LuaJIT is UB. Erased calls are mlua callbacks, which already turn a
  panic into a Lua error; when that error ends the entry, the Rust code that started it unwinds and drops its
  `EntryFrame` (§0) as usual.

Scalar results (`length() -> f32`) are returned directly. A function with any non-native argument stays erased. A
native implementation (E) is preferred over a C thunk.

---

## E. Native implementations

**Builds on:** D's dispatch and argument guards. **Solves:** for a few float operations, even a 2 ns C call dominates.
A Lua body that LuaJIT inlines removes the call entirely:
```lua
-- before (D.2): a C call per operator
local d = a + b * 2       -- 2 C calls, ~4 ns
-- after (E): Lua bodies inlined into the trace
local d = a + b * 2       -- 6 float operations, no call
```
A registered function can carry a hand-written body in the script language, next to its erased implementation and its
C thunk. The metatable takes the cheapest that exists:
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
Bodies ship in the bindings crates, declared through the bindings macro and kept in `.lua` files. The registry can add
or replace them at runtime (E2):
```rust
#[script_bindings(native(luajit = "natives/vec3.lua"))]   // exact macro shape settled during implementation
impl Vec3 { fn add(a: Vec3, b: Vec3) -> Vec3 { a + b } }
```
```lua
-- natives/vec3.lua
return { add = function(a, b) return Vec3(a.x + b.x, a.y + b.y, a.z + b.z) end }
```
**What a body may do.** A body follows the JIT rule and touches only native fields. Its arguments get the same guards
as C thunk wrappers (D4). It never creates references. It gets the raw ctypes through its prologue, but calls one
directly only for `NICHE_FREE` types, where every bit pattern is valid; `Dir3`, niche and enum values it builds
through a validating constructor (B.2).

**Bodies are trusted code**, since they hold the raw ctypes. `set_native` is a Rust API only, never a reflected
function scripts can call.

**Bodies read no globals.** The runtime loads each file with an empty environment and a generated prologue, so every
name a body uses is a chunk local, i.e. an upvalue of the bodies:
```lua
-- what the runtime loads for natives/vec3.lua (raw_load: text mode, empty env)
local Vec3, Dir3C, sqrt, band = ...      -- the ctypes and captured functions the file declares it needs
return { add = function(a, b) return Vec3(a.x + b.x, a.y + b.y, a.z + b.z) end }
```
Scripts can reach the bodies themselves: `Vec3.length` is one. With an environment holding the raw ctypes,
`getfenv(Vec3.length)` handed out a zero-filled `NonZeroU32C()`, and `setfenv` swapped `Vec3` or `math.sqrt` under a
validating constructor (both verified while `getfenv` was reachable). `getfenv` isn't in the script environment now
(SF3), so this is the second line of defence. Reading the shared `math` table at call time had the same problem
without `getfenv`: a script patching `math.sqrt` changed what a validating constructor computed.

**Bodies are loaded with the prelude's `raw_load`, never the global `load`.** Types are imported lazily, possibly
after scripts ran. A script that replaced `load` received the raw ctypes the runtime passed to the chunk (verified: a
zero `NonZeroU32C`).

**Testing.** Bodies are written by hand (E4) and covered by script tests against known results, with no separate
drift check against the Rust implementation (E3). `+ - * /` and `sqrt` match f32 exactly when computed in double and
rounded on store; fused and transcendental operations may not, so their tests matter most. E is built early (E1): it's
small and removes the call from the hottest maths.

---

## Soundness

**Builds on:** everything above assumes scripts can't reach the FFI, can't inspect the runtime's closures, and can't
call privileged functions with chosen arguments. This section shows how that is made true, then lists every rule of
the RFC in one place by the invariant it serves.

### Script boundary (SF3)
The host and scripts use different global tables. The runtime prelude runs against the real `_G`, captures what it
needs into upvalues, and then BMS swaps the state's global table for an **allowlisted script environment**, one per
context:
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
  coroutine = limited_coroutine,    -- copy whose resume/wrap refuse past a nesting limit
  os = { time = os.time, clock = os.clock, date = checked_date, difftime = os.difftime },
  load       = function(c, n, _, e) return raw_load(c, n, "t", e or env) end,   -- text only; default env: env
  loadstring = function(s, n) return raw_load(s, n, "t", env) end,
  require    = script_require,      -- script roots only, own cache; never the registry's package.loaded
  import_namespace = .., export_namespace = .., register_callback = ..,   -- BMS' globals (Rust functions)
}
env._G = env
getmetatable("").__metatable = false   -- its __index is the host's string table
```
**Why an allowlist.** Anything not listed doesn't exist for scripts: `ffi`, `jit`, `debug`, `io`, `package`,
`dofile`, `loadfile`, `getfenv`, `setfenv`, `newproxy`, `collectgarbage`, `module`, the rest of `os`. An earlier draft
stripped dangerous entries from the shared `_G` instead, and had to name every one; twelve review findings were entries
it missed:
```lua
package.loaded.ffi = nil; require("ffi")         -- rebuilt from package.preload
jit.attach(function(...) end, "trace")           -- hands the callback the runtime's metamethods
newproxy(true)                                   -- a finaliser that runs script code inside a metamethod (§0)
io.open("/proc/self/mem", "r+b")                 -- seek to an address from tostring(cdata), write anywhere
package.path = "/home/u/.ssh/?"; require("id_rsa")   -- reads any file; the parse error quotes it
```
The same allowlist suits other runtimes later (SF4).

**Initializers and callbacks are unchanged.** `lua.globals()` reads `LUA_GLOBALSINDEX`, which is now the script
environment. `globals().set("my_api", ..)` in a context initializer and `globals().raw_get("on_update")` in
`lua_handler` both use it. Initializers run after the swap.

**Every route from a script environment to the host table is closed**, each tested with only the allowlist above:

| route | reaches | closed by |
|---|---|---|
| `load(src)` with no env | the current global table | the swap; the wrapper defaults to `env` anyway |
| a new coroutine | inherits the current global table | the swap |
| `getfenv(0)`, `getfenv(runtime_fn)` | the current global table; the host `_G` for prelude closures | not allowlisted |
| the real `require` | `package.loaded.ffi` in the registry | `script_require` |
| `getmetatable("")` | the host's `string` table, as `__index` | `__metatable = false` |
| `debug.getupvalue`, `debug.getregistry` | the runtime's upvalues; the registry with `make_type` | not allowlisted |
| `jit.util.tracek`, `jit.attach` | trace constants (a raw ctype); the runtime's metamethods | not allowlisted |

**Module tables are plain copies per context.** Patching `math.sqrt` affects that context's scripts only, as any
shared global does; the runtime holds its own captured functions. There are no read-only proxies and no wrapped
`rawset`.

**Runtime Lua reads only upvalues.** A runtime function that looked up a global at call time could be redirected: a
script patching `bit.band` once made a typed store skip its access check. Prelude closures keep the host `_G` as their
environment, which scripts can't reach, but they capture everything anyway. Runtime chunks loaded after the swap
(native bodies, E) would get `env`, so they get an empty environment and their names as chunk arguments.

**The runtime never hands a privileged value to script code**: no `return C`, no ctype in an error's arguments, no
`callback(VIEW)`. Upvalues are reachable only through `debug` and `jit`, so returning them is the only way left to
leak them. Never put into `env` or a namespace table: `make_type`, the prelude's runtime table, or anything that calls
them with script-chosen arguments. `make_type(idx, src)` runs `src` with the raw ctypes as arguments.

**Script-callable runtime functions trust none of their arguments.** Wrappers, iterators and native bodies are
ordinary functions a script can call with anything (C's iterator state is one example). As defence in depth, every
runtime function that reads its argument's words or casts it to a view starts with `ffi.istype` on it. Scripts can't reach the
metamethods now, but when `jit` was reachable a script got the reference `__index` from `jit.attach` and called it
with `0x10`: `ffi.cast(VIEW, 0x10)` read address 0x10 (verified: a segfault). The guard folds away in traces, where
the ctype is known.

**Erased calls convert every argument before claiming.** Converting a script table can run its `__index` or
`__len`, i.e. script code, which may call back into Rust. With a claim or a `&mut` held, that breaks I2 (reasoned).
Today's argument conversion already runs first; the rule keeps it so.

**Allowlisted C functions must be safe with any script input.**
- Every allowlisted C function must find the globals it uses in `env`: LuaJIT's `print` looks up `tostring` through
  the current global table (verified: "attempt to call a nil value" without it).
- None may pass script strings to libc unchecked. LuaJIT's `os.date` hands its format straight to `strftime`
  (`lib_os.c`, `os_date`). An invalid conversion specifier is UB in C, and the MSVC runtime aborts the process on one;
  Lua 5.2 added a check for exactly this. `checked_date` allows only the C89 specifiers (`%a %A %b %B %c %d %H %I %j
  %m %M %p %S %U %w %W %x %X %y %Y %Z %%`) before calling `os.date` (reasoned from the source). The rest raise on bad
  input (verified): `string.format` (`%n`, `%5$s`, `%999999d`, `%ls`), `tonumber` bases, `unpack` of 10⁹ values.
- Nested coroutines overflow the C stack: `local function f() return coroutine.wrap(f)() end f()` segfaults, and does
  today. `limited_coroutine`'s `resume` and `wrap` refuse past a nesting limit (verified: an error instead).

**Only source is loaded.** LuaJIT doesn't verify bytecode, and crafted bytecode reads and writes memory, so `load` is
text mode and `script_require` reads source only. A script with file access once wrote `string.dump` output to disk
and `require`d it. `string.dump` stays: its output can't be loaded.

**Creating the state.** mlua's safe mode refuses to load `ffi`, so BMS creates the state with
`Lua::unsafe_new_with(StdLib::ALL_SAFE | StdLib::FFI)` and disables C modules (`package.loadlib`, the C searchers) in
the host table. mlua's `Lua::new()`, used today, already loads `jit` and accepts binary chunks
(`load(string.dump(f))` verified): both are holes in BMS today, independent of this RFC.

**What a script can still hold doesn't lead to a ctype.** `getmetatable(cdata)` returns the string `"ffi"`, and a
cdata has no constructor field.

**Limits.** BMS' `unsafe_lua_modules` feature, which lets scripts load C modules and the unsafe standard libraries,
voids every guarantee here: a C module can do anything. Opting back into `io` or `os.execute` likewise voids it (SF4).
And the guarantee is only as strong as LuaJIT itself: LuaJIT isn't hardened as a sandbox, and a JIT or parser bug is
an escape this design can't close. Shipping a pinned, patched `luajit-src` is the mitigation.

### Rules by invariant
Every rule in this RFC, grouped by what it protects. An implementation that keeps all of them keeps the invariants.

**I1: cached addresses are current.**
- `current` (reads) or `writable` (stores) runs right before every typed access, with no Rust and no script code in
  between (A.5, A.6).
- A right-hand-side reference is resolved before that check (A.6).
- Every global write claim (the only route to archetype moves, despawns, column reallocation and resource
  insert/remove) calls `structural_change`, which gives
  every live entry on the thread a fresh epoch and marks it dirty (§0).
- Every entry into script code is an `EntryFrame`, including calls of Lua functions Rust holds; it sets a fresh
  epoch; nested entries restore the outer epoch (unless dirty) and `THIS_RUN`; the outermost exit sets a fresh one;
  values come from one global counter (§0).
- Epochs live in `Arc` allocations the state co-owns (§0).
- Finalisers, userdata `Drop` and debug hooks never move rows, free slots or bump epochs; `newproxy` isn't
  allowlisted (§0).
- `address` is the value's own address or 0: a path with an unstable step is never cached; enum steps carry guards,
  checked on every access (A.3).
- Only component and resource bases ever fill `address`; owned and asset references are erased (A.6, R11).
- Iterators check the epoch before reading the batch; references are stamped with the batch's epoch; absent terms
  are `nil`; every term is per-row pointers filled by core (C).

**I2: no Rust borrow while Lua runs.**
- Every resolve claims, computes the address and releases (§0).
- The cache is the grant: `address` and `changed_tick` are filled only by the resolve that proved them, and written
  back together; Lua only copies a parent's or the batch's (A.2, A.6, C).
- `FromScript` may skip the world lookup, never the claim (A.7).
- Rust copies references out of cdata and writes the cache back once (A.2).
- Erased calls convert arguments before claiming (Soundness).
- C thunks touch no world and see only per-wrapper scratch memory, one scratch per pointer (D, D.2).

**I3: scripts hold no ctype, raw pointer or unvalidated constructor.**
- Public reference ctype: `const` scalars only; the view is private (A.2).
- Native ctypes are scalar-only; nested reads are `const` copies; arrays are name-table copies (B.1).
- Scripts get constructor functions, never ctype objects; only `NICHE_FREE` types and tagged variants get generated
  ones (B.2).
- Batches, output slots, `SCRATCH`, `rust_fn`, `push_ref`, `make_type` live in upvalues or the registry (A.4, C, D.2,
  Soundness).
- Iterators return entity copies, never `Entity &` (C).
- The script boundary: allowlist, closed routes, text-only loading, runtime reads only upvalues, no privileged value
  handed out (Soundness).
- Native bodies: empty environment, chunk-local names, loaded with `raw_load` (E).

**I4: Rust reads only valid bit patterns.**
- Every store is leaf by leaf; each tag has one scalar type; a variant switch writes all its leaves, then the tag
  (B.1).
- `C_READ_ONLY` and niche fields are `const`; whole-value stores require `istype` of a constructor-made value (B.2).
- `char` isn't native (B.2).
- Rust checks every cdata's ctype id before reading it; `const` copies are refused as `&mut` (A.2, D.2).
- Every thunk and native body wrapper guards its arguments with `check` (D.2).
- A failed thunk raises before its result is read (D.2).

**I5: freed allocations are errors.**
- Generational ids; a slot whose generation reaches `u32::MAX` is retired (A.4, [01](01_allocator.md)).
- `allocate` returns a `StrongRef`: every count has a holder, and there is no sweep (A.4).
- Releases only enqueue; the queue drains outside Lua (A.4).
- Derived references take a count (A.4).

**Process safety.**
- Every `extern "C"` function catches panics (D.2).
- Runtime functions trust no argument; view casts start with `istype` (Soundness).
- Coroutine nesting is limited; `os.date` formats are checked (Soundness).

### Checked and sound
These were examined in review and need no further rule:
- Typed loads and stores: the check then the access, with no Rust and no script code in between (§0's finaliser
  rule; `newproxy` not allowlisted).
- Aliasing (I2): Rust borrows end before Lua resumes; a callback from Rust opens an entry with a fresh epoch.
- Output slots and `SCRATCH`: reachable only through wrapper upvalues; C thunks touch no world, so they never re-enter
  Lua.
- SF1's header offset holds for all cdata kinds; `int64` and complex cdata are rejected by the id lookup (verified by
  the external review). Copy-out and write-back ordering with the per-state table.
- Re-entrancy: nested entries with query iterators, coroutines resumed across callbacks, and nested structural changes
  all hit the epoch check. Errors or stack overflow in the middle of a metamethod leave no unsafe
  state. Releases drain only at the outermost entry's drop, never under a nested entry's outer read guard.
- FFI calls and `memcpy` are barriers for load forwarding (IR dumps). A derived counted reference is retained before
  `ffi.gc`, so a failure leaves a leak, never a double free.
- Counts: only the prelude's `push_ref` and `derive_counted` build a counted reference, and scripts can't copy a
  cdata's bytes into a new one. `retain`
  aborts on overflow like `Arc`.
- Guarded enum leaves, tagged and niche: the guard checks and the access run in the same metamethod; the sparse and
  absent iterator branches.
- Loads through `const` pointers (the epoch) aren't treated as read-only by LuaJIT: no `READONLY` flag is emitted
  for them, and a loop with a C call that bumps the epoch sees every bump (verified).
- Scripts can call generated constructors of `NICHE_FREE` types and tagged variants only, and every bit pattern they
  can produce is valid; odd arguments (`1LL`, tables, references) only raise. No ctype object, raw or `const`, enum or
  `C_READ_ONLY`, is ever handed to scripts (B.2, L6).
- `Dir3`'s unit length is a library invariant, not a validity one (B.2).

---

## Use cases

| # | script | today | new | concepts |
|---|---|---|---|---|
| U1 | query loop over native components | C to Rust call per field | loads and stores | A, B, C |
| U2 | `get_component`, then fields | C to Rust call per access | one C to Rust call, then loads | A.7 |
| U3 | resources, callback arguments | C to Rust call per access | one refresh per callback, then loads | A.7 |
| U4 | maths on native values | C to Rust call + slot per operator | C call (D.2) or inline (E) | B, D, E |
| U5 | `Changed` / `Added` | Rust filter | Rust filter, at batch fill | C |
| U6 | enum payload with an overlay | C to Rust call | tag compare + load | A.3, B.1 |
| U7 | `Vec`, map, `String` fields | C to Rust call | C to Rust call | A.3 |
| U8 | script-created non-native value | `Arc` | slot + count | A.4 |
| U9 | value stored across calls | `ScriptValue` with an `Arc` | `ScriptValue` with a `StrongRef` | A.4 |
| U10 | structural change during a callback | — | next access refreshes; inside a query loop, an error | §0, C |
| U11 | matrices and other nested values | C to Rust call per access | flattened: loads, `const` copies | B.1 |

**U1: query loop**
```lua
for e, t, v in query(Transform, Velocity) do              -- one C call per table
  t.translation = t.translation + v.linear * dt          -- 2 Vec3 loads (sunk), maths (E), 3 leaf stores + tick
end
```
No call per entity. A C thunk in the body would cost its call and reload the epoch every iteration; native bodies
avoid both.

**U2: one entity**
```lua
world.get_component(e, Health).current = 10   -- erased: one C to Rust call; the store fills the cache, then 1 store + tick
```
World functions never get C thunks (D5), so `get_component` stays a C to Rust call; later accesses in the same
callback are loads.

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
for e, t in query(Transform, Changed(Transform)) do ... end   -- filtered by core at fill time: no per-row work in Lua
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
Only the world lookup is saved. A guarded `Vec` step (like the enum tag) is the next step if this shows up in
profiles.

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
Messages, script components, curried receivers and user resources hold `StrongRef`s: `Clone` retains, `Drop`
releases.

**U10: structural change during a callback**
```lua
local player = world.get_component(p, Health)
world.spawn(Bullet)          -- structural_change: a fresh epoch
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
Engine bench, frame ms. Measured on the earlier experimental stack (views, a row cursor, generic-ABI C thunks), not
this design, and each scenario mixes U1–U4:

| | S1 | S2 |
|---|---|---|
| main | 15.2 | 23.5 |
| + cached component references | 7.4 | 13.3 |
| + batched iteration | 2.2 | 4.0 |
| C thunks without cached references | 14.1 | 20.6 |

C thunks alone barely help: their arguments were still userdata, converted on every call. The C thunk micro benchmarks
are in D.1 and D.2.

**This design, prototyped** (a local scratch crate, not pushed: §0, A.2–A.6, C, D and E on `bevy_ecs` 0.20, with
BMS's `WorldAccessGuard` for claims and today's `ReflectReference` + `dispatch` as the erased path; hand-written
`TYPES`, thunks and natives instead of generated ones; no assets or dynamic paths). S1 median frame ms, same scenario
and checksum as the engine bench:

| | 1000 entities | 10000 entities |
|---|---|---|
| BMS today (LuaJIT) | 17.1 | 166.8 |
| prototype | 0.23 | 2.4–5.0 |
| prototype, trail as a ring buffer (measured before finding 98) | 0.27 | 3.0–5.4 |
| Godot (GDScript) | ~0.3 | ~3.8 |
| Rust Bevy | 0.008 | 0.10 |

Ranges are across fresh processes, with zero steady-state trace aborts ([JIT rule](#jit-rule)). The 10000-entity
gap to Godot is the script's own allocation (a new trail table per push) and the unread `Bouncy` term (C), not the
references.
Criterion medians, today's BMS against the prototype: field get 1.03 µs → 225 ns (a stale reference: one
`refresh`), field set 1.13 µs → 232 ns, field get ×1000 1.0 ms → 0.99 µs, field set ×1000 1.05 ms → 0.74 µs,
1000-entity query iteration 425 µs → 28 µs, 10000 `Transform` writes 32.3 ms → 248 µs. These were measured with
simulated claims; on the real guard the loops and S1 are unchanged. An empty callback costs 34 ns with simulated
claims, 293 ns building the `RegistryCache` and the exclusive guard per entry as today, 128 ns with the cache built
once, and 81 ns with the guard kept too (§0, finding 99).
An erased access (a non-native `f32` field through `dispatch`) costs ~270 ns, against ~1 ns typed; an owned value's
field (A.4, through the allocator) ~150 ns. A guarded path (A.3) reads at 0.90 µs ×1000, against 1.03 µs unguarded:
no measurable cost. D.1's chained-`scale` benchmark: C thunk 4.5 ns/iter, native body 2.4 ns, both allocation-free,
matching D.1's table.

Soundness, as tests on the real guard: a reference cached by the outer frame or an earlier callback, used inside a
nested entry while Rust holds the component's write claim, fails its claim and never stores (I2), and works again
after the nested entry restores the outer epoch; a read-only system reads rows and references, and every store fails
in the slow path (F1); with an `ArchetypeFilter`, a query that also matches an archetype outside it fails at
`query()`, before any row (C); `r.f = r` and a nested erased get inside an erased set copy out, so no two `&mut`
alias (A.2); a `Vec<Vec3>` element stays an erased reference, correct after the `Vec` reallocates (A.3, finding 80); a
payload reference fails its guard on read, store, `value_of` and as a method argument after Rust switches the
variant mid-callback (A.3); owned values: a derived reference keeps the slot alive (R7), the last finaliser's release
frees it at the outermost entry's exit and never in a nested one, and the freed id fails by generation (A.4, I5);
thunks refuse a `Quat`, a reference to one, a number, a string and `nil` where a `Vec3` goes (D4), and raise on an
error status and on a panic (D).

What a `Copy` reference saves outside LuaJIT, measured with callgrind on today's Lua 5.4 path (share of the loop's
instructions):

| cost | `t.translation.x` | `t.translation:length()` | removed by |
|---|---|---|---|
| `push_path` (`Vec<ReferencePart>` growth) | 5.7% | 1.6% | `Copy` (`PathRef`) |
| dropping `ReflectReference` (path `Vec`, `Arc`) | 3.6% | 2.8% | `Copy` |
| world lookup (`reflect_unsafe`) | 4.9% | 3.2% | the cached address |
| userdata creation + `GCTM` | 23.8% | 20.7% | cdata, LuaJIT only |

About 9% of a field access and 4% of a method call come from the reference representation itself; other languages
weren't measured.

---

## Decisions
| id | decision | section |
|---|---|---|
| R1 | native values are by-value cdata, one representation; erased returns use output slots | A.4 |
| R2 | static paths interned; dynamic paths in counted slots | A.3 |
| R3 | weak asset ids; a `StrongRef` keeps a strong handle | A.4 |
| R4 | one `EntryFrame` per script entry, including calls of Lua functions Rust holds; it owns its batches and saves and restores the epoch (unless dirty) and `THIS_RUN`; only the outermost drains releases | §0, A.4 |
| R5 | one generic `ReflectReference` ctype, dispatching on `type_index` | A.2 |
| R6 | caches filled lazily | A.5 |
| R7 | derived references from owned values take a count | A.4 |
| R10 | `allocate` returns a `StrongRef` (count 1); no floating slots, no sweep | A.4 |
| R11 | only component and resource bases cache an address, and only for fully stable or guarded paths; owned values and assets are fully erased | A.3, A.4, A.6 |
| D2 | write-through | A.6 |
| L1 | construction and stores follow `FfiField`; no marker trait | B.2 |
| L2 | only explicitly registered native types get layouts; no measured offsets | B |
| L3 | `FfiField::flat_fields` in the ffi crate: scalar leaves with offsets, `const`-ness and enum guards | B.1 |
| L4 | nested fields of values read as `const` copies; write-through only through references | B.1 |
| L5 | every store into world memory is generated leaf by leaf from `flat_fields`; each tag has one scalar type; a variant switch writes its leaves, then the tag | B.1 |
| L6 | scripts construct native values through the generated, LAD-declared `T.new`; `T(...)` is an undocumented shorthand; scripts never hold a ctype object | B.2 |
| L7 | tagged enum variants (payloads are `NICHE_FREE`) get generated Lua constructors; `#[untagged]` niche variants need a Rust constructor | B.2 |
| L8 | access plans: core compiles `flat_fields` into guard/load/store ops, verified by a Rust test; Lua code is printed from them | B.1 |
| C1 | scripts get iterators, never raw arrays | C |
| C2 | one batch shape for every term: per-row address and tick pointers filled by core, filters applied at fill | C |
| C3 | one step function per term count; the position in a state cdata whose ctype carries the count; scripts query only what the loop reads | C |
| R12 | the runtime reads a reference's public words and builds references with one constructor call; the view is for the slow path only | A.2 |
| R13 | a stale native access refreshes the cache once, then takes the fast path; non-native fields stay erased | A.5, A.6 |
| J1 | hot loops have zero steady-state trace aborts and no per-row allocation, both tested by count | §0 |
| C4 | `compile` checks the `ArchetypeFilter` for every matched archetype and raises before any row: all or nothing | C |
| R14 | a guarded path's guard id is in the high half of the reference's offset word, tested on every typed access | A.3 |
| G1 | the exclusive guard and its registry cache are kept per state (`GuardCache`), rebound to each entry's world borrow | §0 |
| D1 | typed prototypes with flattened arguments and a result scratch | D.1 |
| D3 | no public C API unless it simplifies the code or moves logic into core | D |
| D4 | every C thunk and native body wrapper guards its arguments with one `check` helper (`istype` alone, never `~= nil`), accepting matching references | D.2 |
| D5 | C thunks are opt-in (`#[script_bindings(thunk)]`) and only for world-free functions; world functions stay erased | D |
| D6 | thunks see only Lua-owned memory: reference arguments are read through `value_of`, `&mut` ones stored back through `__newindex`'s path (measured +1.5 ns per `&mut` call on a reference) | D.2 |
| E1 | native implementations come early | E |
| E2 | bodies in the bindings crates (macro + `.lua` files); the registry can add or replace them | E |
| E3 | no drift checks; script tests | E |
| E4 | no generated bodies | E |
| F1 | the cache is the grant: a resolve fills `address` (typed reads) and `changed_tick` (typed stores) only where it proved them, and they're written back together; no separate flags; a resolve tries the write checks first, so the grant follows the entry's access, not the first access; immutable components never get a tick pointer | A.2, A.6 |
| SF1 | Rust reads the ctype id from LuaJIT's `GCcdata` header, offset checked at startup | A.2 |
| SF2 | a structural change inside a query loop is an error; one epoch per state, bumped through the thread's entry stack | §0, C |
| SF3 | the host keeps the real `_G`; after the prelude, `set_globals` swaps in an allowlisted script environment, one per context (shared contexts still share globals); text-mode loading only | Soundness |
| SF4 | the allowlist excludes filesystem and process access (`io`, `os.execute`, ...); opting back in is per state and voids the no-UB guarantee. Other runtimes adopt the same allowlist later | Soundness |

**Open**
- R8: deferred (A.8).
- Whether a change-tick store from Lua also needs Bevy's column summary tick (A.6).
- How native constructors check library invariants (`Dir3`, B.2).
- Where `release` finds its queue without the allocator ([01](01_allocator.md)).
- Why LuaJIT allocates a `for` loop's unread row references, and whether it can be fixed there (C, finding 91).

---

## Appendix: Findings
History, not specification: every rule above is stated where it applies. Twenty review rounds plus two external
reviews (findings 60–73, 74–79 and 80–85) and a prototype (86–101) found these holes in earlier drafts; every one was reproduced in LuaJIT unless marked. Superseded
fixes are marked; the current rule is in the section named.

| # | hole in the earlier draft | fix | where |
|---|---|---|---|
| 1 | named reference fields bypass the metamethods: `r.cache.address = 0xdead` | `const` scalar public ctype, private view | A.2 |
| 2 | the first fix, `const uint8_t __bms[N]`, is 1-aligned (Rust reads 8-aligned) and an array: `(r.__bms + 1e5)[0]` reads anywhere | `const uint64_t __b0 .. __bW` | A.2 |
| 3 | Rust reads cdata bytes without checking the ctype: `world.despawn(pos)` reads floats as an `Entity` (reasoned) | ctype id from the header | A.2, SF1 |
| 4 | LuaJIT rejects any whole-struct store into a type with a `const` field, even a valid `Dir3` | `istype`, then copy through a mutable view (superseded by 64) | B.1 |
| 5 | a finaliser frees a slot while Rust holds `&mut ReflectAllocator` (reasoned) | release at 0 queues; the sweep frees (superseded by 24, 60) | A.4 |
| 6 | re-boxing an owned value leaves current caches dangling (reasoned) | in-place writes only (superseded by 77: owned values never cache) | A.4 |
| 7 | a structural change inside a query loop leaves the batch dangling (reasoned) | per-row epoch check: error | C, SF2 |
| 8 | adding an asset or removing a resource moves or frees what a base points into, without an epoch (reasoned) | bump `structural` (assets: superseded by 66) | §0 |
| 9 | `char` listed as a native field: a `uint32_t` store can make a surrogate | not an `FfiField` | B.2 |
| 10 | array fields of native values: `(m.data + 8)[0] = 1` writes past the struct | scalar-only ctypes | B.1 |
| 11 | nested struct fields return a `T &` that doesn't keep the parent alive: use after free | flattened, `const` copies | B.1 |
| 12 | `require("ffi")` after clearing `package.loaded` rebuilds it from `package.preload` | strip `preload` too (superseded by 58) | SF3 |
| 13 | `getfenv(f)` and `load`ed chunks see the runtime's globals | nothing privileged in globals | SF3 |
| 14 | flattened C thunk arguments accept any cdata with the same field names (`Quat` for `Vec3`): wrong values, not UB | `istype` guards | D.2, D4 |
| 15 | per-state `context` counters collide: a reference cached in state A passes `current` in state B and skips B's access checks (reasoned) | one global epoch counter | §0 |
| 16 | a reference passed by pointer to a C thunk skipped `current`, guards and `READ_ONLY` (reasoned) | checked in the wrapper (now: thunks never get world pointers, D6) | D.2 |
| 17 | `m.data` for an array field, even as a `const` copy, is an array cdata: pointer arithmetic | scalar-only copy with `__index` | B.1 |
| 18 | a `const` copy passed as `&mut` (to a C thunk or an erased call) silently loses the write | refused, by ctype id | A.2, D.1 |
| 19 | a query iterator kept in a global or coroutine and resumed in a later callback reads freed batch buffers; a nested query could overwrite the outer batch (reasoned) | `context` check per row; one buffer per iterator | C |
| 20 | owned values had `changed_tick = 0`: every typed store wrote to address 0 (reasoned) | a per-state dummy tick (superseded by 61) | A.6 |
| 21 | a reference on the right of a store was loaded with the field's ctype whatever its type: an `Entity` field could get float bits (reasoned) | `type_index` must match | A.6 |
| 22 | typed stores into assets skip `AssetEvent::Modified` (a bug, not UB) | assets write erased | A.6 |
| 23 | `jit.attach` hands scripts the runtime's metamethods; `__index(0x10, k)` casts the number to a view | strip all of `jit` (superseded by 58); view casts guarded by `istype` | SF3 |
| 24 | `release` decremented the count inside `slots` from a finaliser (while Rust may hold `&mut`) or another thread (while `slots` reallocates) (reasoned) | release only enqueues; the queue drains outside Lua | A.4 |
| 25 | a panic in a finaliser or epoch getter would unwind into LuaJIT (reasoned) | every `extern "C"` function catches panics | D.1 |
| 26 | a failed C thunk could still return its zeroed `out` slot, an invalid `Dir3` (reasoned) | raise before returning `out` | D.1 |
| 27 | runtime Lua looked up globals at call time: a script patching `bit.band` bypassed `READ_ONLY` | capture every global in the prelude | SF3 |
| 28 | a query iterator trusted its control variable: `iter(nil, -1e6)` read out of bounds | position in an upvalue, bounds-checked | C |
| 29 | a global `STRUCTURAL` is bumped by the render world in parallel: spurious SF2 errors in every query loop (reasoned) | one counter per `World` (superseded by SF2: render-world changes reach only its own thread's entries) | §0 |
| 30 | `value_of` checked the source's type but not its enum guards (reasoned) | guards checked too | A.6 |
| 31 | a re-entrant callback overwrote the outer `context`: every outer reference went stale and outer query loops failed (reasoned) | save and restore around each entry | §0 |
| 32 | a nested callback's sweep freed the outer call's floating slots while Rust still held their pointers (reasoned) | sweep only at the outermost callback (superseded by 60) | A.4 |
| 33 | a nested callback's end freed the outer callback's batch buffers (reasoned) | freed per entry | C |
| 34 | native bodies read the shared `math` table, which scripts can patch: validation bypassed (a bug, not UB) (reasoned) | `NATIVE_ENV` copies (superseded by 43) | E |
| 35 | the iterator advanced `changed: Tick*` by `row * TICK_SIZE` elements: tick stores outside the column (reasoned from LuaJIT's pointer arithmetic) | `term.changed + t` (superseded by C2: per-row pointers, no Lua row arithmetic) | C |
| 36 | the iterator used the archetype row as the table row in sparse batches: another entity's component (reasoned) | `rows[row]` (superseded by C2: per-row pointers, no Lua row arithmetic) | C |
| 37 | the iterator stored pointers into `uintptr_t` fields, which LuaJIT rejects | `cast(UPTR, ...)` | C |
| 38 | thunks had no stated source for the world and context; on re-entry they would stamp the outer context (reasoned) | a thread-local, saved and restored (superseded by 63) | D |
| 39 | `require` loads bytecode files: with `io`, a script writes `string.dump` output to disk and requires it | text-mode Lua searcher | SF3 |
| 40 | the iterator read `batch.len`, `batch.structural` and `batch.context` from a buffer that may already be freed, to check whether it was freed (reasoned) | epochs copied into upvalues; checked before any read | C |
| 41 | `__newindex` called `value_of`, possibly a C to Rust call, between its `current` check and the store (reasoned) | right-hand side resolved first | A.6 |
| 42 | a `newproxy` finaliser runs script code at an allocation inside a metamethod, between `current` and the store: a despawn there frees the target | `newproxy` not allowlisted | §0, SF3 |
| 43 | `getfenv(Vec3.length)` returned the native environment with the raw ctypes; `setfenv` swapped a validating constructor's `Vec3` or `sqrt` | bodies use chunk locals, empty env | E |
| 44 | an erased call converting a table argument after claiming would run its metamethods, i.e. script code, under the claim (reasoned) | convert first | SF3 |
| 45 | an absent `Option<&T>` term (NULL column) still built a reference: `NULL + t * SIZE` is non-zero, passes `current`, and loads from a low address | `nil` for absent terms (superseded by C2: per-row pointers, no Lua row arithmetic) | C |
| 46 | `FromScript` skipped the world lookup for a current cache, and with it the claim: `f(&mut t.translation, &t.translation)` aliases (reasoned) | skip the lookup, never the claim | A.7 |
| 47 | an array copy's `[i]` implemented as `cast(ptr, a)[i]` reads `a[1e5]` | name table | B.1 |
| 48 | `FIELDS[type_index][k]` indexed nil for non-native types instead of going erased (a bug, not UB) | an empty table per type | A.5 |
| 49 | Lua run outside a BMS entry (a user's `mlua` call from a system holding `&mut T`) kept the last callback's context: its caches passed `current` and stored into the borrowed component (reasoned) | fresh context on the outermost exit | §0 |
| 50 | bodies were loaded through the global `load` when a type is imported, possibly after scripts ran: a script's `load` received the raw ctypes passed to the chunk | the prelude's `raw_load` | E, 03 |
| 51 | the iterator returned `batch.entities[row]`: indexing a pointer gives an `Entity &` into the batch buffer; kept in a global, it read freed memory next frame | return a copy, `ENTITY_CT(...)` (sunk) | C |
| 52 | read-only module proxies left the originals in `package.loaded` and as the string metatable's `__index`: both patchable (bugs between scripts, not UB) | proxies in both places (superseded by 58); string metatable protected | SF3 |
| 53 | a C thunk's `&mut` argument checked `READ_ONLY` but not `ERASED_WRITES`: an asset written through a thunk never re-uploads (a bug, not UB) | both flags go erased (now: assets never cache, D6 stores through `__newindex`'s path) | D.2 |
| 54 | Lua held raw pointers to epochs stored inline: a `LuaState` moved by a growing `Vec`, or a removed `StructuralEpoch` resource, left them dangling (reasoned) | each in an `Arc` the state co-owns (the `StructuralEpoch` half superseded by SF2) | §0 |
| 55 | native values had no `__eq`: `e == target` compared cdata addresses, false for two copies of one entity (a bug, not UB) | generated `__eq` | B.1 |
| 56 | `io` writes any memory: `io.open("/proc/self/mem", "r+b")`, seek to an address from `tostring(cdata)` or `/proc/self/maps`, write | not allowlisted by default | SF3, SF4 |
| 57 | with `io` gone, `require`, `dofile` and `loadfile` still read any file; a parse error quotes it (`package.path = "/home/u/.ssh/?"`): a leak, not UB | `dofile`/`loadfile` not allowlisted; `require` only under script roots | SF3 |
| 58 | stripping from the shared `_G` was a denylist: findings 12, 23, 39, 42, 52, 56 and 57 were all entries it missed | host `_G` untouched; scripts get an allowlisted environment via `set_globals`; supersedes the strip list, the read-only proxies and the `rawset` wrapper | SF3 |
| 59 | `os.date(fmt)` passes the script's format to `strftime`: an invalid specifier is UB in C and aborts under MSVC (reasoned from `lib_os.c`) | `checked_date`: C89 specifiers only | SF3 |
| 60 | the global sweep at the end of "the outermost callback" freed floating slots of entries still running: another state's entry on another thread, or nested inside an erased call (reasoned) | `EntryFrame` frees only its own floating slots; the sweep is gone (superseded by R10: `allocate` returns a `StrongRef`) | A.4 |
| 61 | owned values took typed stores without a claim: two parallel script systems holding one `StrongRef` race (reasoned) | owned values never get `TYPED_WRITE` (superseded by 77) | A.6 |
| 62 | sparse-set terms were indexed with the table row: another entity's value, or past the array (reasoned) | per-row addresses filled by Rust (superseded by C2: per-row pointers, no Lua row arithmetic) | C |
| 63 | thunks for every all-native signature included `world.despawn`, whose observers run script code inside an FFI call; `lua_pcall` on the same state from an FFI call segfaults | thunks opt-in and world-free | D |
| 64 | the JIT forwarded a tag load across a whole-value store of a different IR type: payload stores under the wrong variant, invalid bit patterns | every store leaf by leaf, one scalar type per byte | B.1, A.6 |
| 65 | a replaced `StructuralEpoch` (or a state moved to another `World`) is bumped where Lua doesn't look: despawns in query loops go unnoticed (reasoned) | `Arc::ptr_eq` in `EntryFrame::new` (superseded by SF2: no world counter) | §0 |
| 66 | `Assets::add` reallocates behind a resource write claim BMS can't hook: a typed asset read after it reads freed storage (reasoned) | asset references never typed | §0, A.6 |
| 67 | `nil` becomes NULL for a struct pointer parameter: `Vec3.scale(nil, 2)` dereferences NULL; the old "pointer arguments need no guard" note was wrong | `check` on every wrapper, D.1 included | D.1, D.2 |
| 68 | `erased_get(&mut ReflectReference)` into the cdata: `r.f = r` or a table argument touching `r` during conversion aliases it (reasoned) | copy out, write the cache back once | A.2, A.5, A.7 |
| 69 | one global ctype-id table: ids differ per state with declaration order and lazy imports (reasoned) | per state | A.2 |
| 70 | `istype(Vec3, Vec3)` is true for the ctype object; `cast` of it gives a pointer equal to its id; `rawequal` rejects it but stops the trace | scripts get constructor functions, never ctypes (no measured cost) | B.2, D.2 |
| 71 | immutable components got typed stores, which `reflect_mut` refuses today (a bug, not UB) (reasoned) | no `TYPED_WRITE` | A.6, C |
| 72 | nested coroutines overflow the C stack: `local function f() return coroutine.wrap(f)() end f()` segfaults (exists today) | `resume`/`wrap` with a nesting limit | SF3 |
| 73 | with a generated `__eq`, `v == nil` calls `__eq(v, nil)`, and guards written `a ~= nil` do too | `__eq` returns false for other types; guards use `istype` alone | B.1, D.2 |
| 74 | Rust wrote back only the cache, so `TYPED_WRITE` in the cdata outlived the resolve that granted it: a later read resolve left `changed_tick = 0`, and the stale flag allowed a store without a write claim, then a tick store to NULL (reasoned) | the cache is the grant; flags removed | A.2, A.6 |
| 75 | `value_of` and Rust's erased path trusted any current cache; an asset whose address was ever filled is read after `Assets::add` freed its storage (reasoned) | only component and resource bases fill `address` | A.6 |
| 76 | a Lua function passed to Rust was called with no `EntryFrame`: a binding holding `Mut<T>` calls it, and a reference it cached earlier passes `current` and stores into `T` (reasoned; `script_value.rs` calls it directly) | calls of held Lua functions are entries | §0 |
| 77 | owned values kept typed reads: an unclaimed load on one thread races a claimed erased write on another (reasoned) | owned values fully erased (supersedes 6, 61) | A.6 |
| 78 | a nested entry left its own `THIS_RUN`: the outer callback's later stores were stamped with another system's tick (a bug, not UB) | saved and restored with `context` | §0 |
| 79 | CI's "`current` always fails" mode re-resolved every access and so hid missing epoch bumps (a test gap) | verify each passing `current` against a fresh resolve (superseded: the bump lives in the global write claim, which no path skips) | §0 |
| 80 | `address` held the end of the stable prefix while `type_index` named the end of the whole path: `path.points[3].x = 5` on a `Vec<Vec3>` stored a float over the `Vec`'s header (reasoned) | `address` only for fully stable or guarded paths | A.3 |
| 81 | the write grant followed the first access: after a read, every `t.translation.y = i` built a tick-less child and went erased (a performance bug) | resolve tries the write checks first | A.6 |
| 82 | unit-variant constants were mutable cdata: passed as `&mut` to an erased call, the write-back changed `EulerRot.XYZ` for the whole context (a bug, not UB) | built with the `const` ctype | B.2 |
| 83 | `push_path` returned a bare reference after allocating a dynamic path slot: a count nobody held (reasoned) | returns a `StrongRef` | [02](02_reflect_reference.md) |
| 84 | every `EntryFrame` drop drained releases under the write lock; a nested entry inside an erased call holding the read guard deadlocks (reasoned) | drain at the outermost drop only | §0, A.4 |
| 85 | scripts shared the metatype's method table: patching `Vec3.normalize` changed `v:normalize()` inside native bodies (a bug, not UB) | private table; scripts get a copy | B.2 |
| 86 | `ffi.cast(VIEW, r)` on a reference built in a trace kept it from being sunk: 64 bytes per child (prototype, a performance bug) | read the public words; build with one constructor call | A.2, JIT rule |
| 87 | a fresh iterator closure per `query` call: later callbacks' rows exited to unsunk side traces, 68 bytes per row (prototype, a performance bug) | one step function per term count, position in a state cdata | C |
| 88 | with the position in a state cdata, `step3(s1)` read past a one-term batch's terms (reasoned) | a state ctype per term count | C |
| 89 | tail calls in the metamethods hit the loop unroll limit; S1's integrate loop was blacklisted and ran interpreted (prototype, a performance bug) | no tail calls on hot paths | JIT rule |
| 90 | a stale native access went fully erased: a path walk and a value conversion where a resolve suffices (reasoned; a performance bug) | `refresh`, then the fast path once | A.5, A.6 |
| 91 | a term the loop body never read was allocated on every row: 64 bytes (prototype, a performance bug) | open in LuaJIT; documented, scripts query only what they read | C |
| 92 | an aborting hot loop was compiled in some processes and blacklisted in others: the same build at 1.2 or 15 ms (prototype) | zero steady-state aborts, tested by count | JIT rule |
| 93 | `iter_for` made closures, so its return (`UCLO`) aborted every `query` call, and the spec's short key loops aborted too (prototype, a performance bug) | the build in its own function; Rust reads the spec | JIT rule |
| 94 | an `each` helper raised register pressure until S1's side traces couldn't be assembled (prototype, a performance bug) | keep the per-row loop a plain `for` | JIT rule, C |
| 95 | the batch fill is a C call, so a claim it fails, or an archetype the system's filter forbids, has no way to raise (prototype) | `compile` claims each term and checks every matched archetype against the filter, all or nothing; the fill only picks read or write per archetype | C |
| 96 | each entry rebuilds the `RegistryCache` and a guard: ~300 ns, 8× an empty callback (prototype, a performance cost today's callbacks share) | both kept per state (finding 99): 293 → 81 ns | §0 |
| 97 | today's `set` holds the target's write claim while it reads the value, so `l.points = l.points` fails its claim (prototype; the same with today's userdata) | an error, not UB; copy-out keeps the new side sound | A.2 |
| 98 | with a guard test on every access, a row's `__b5` loaded from the batch template was one more live value per term, and S1's side traces failed to assemble (NYICOAL) at steady state (prototype, a performance bug) | rows built with the constant 0; the test folds away, and S1 got faster (3.8–5.5 → 2.4–5.0 ms at 10000) | C, A.3 |
| 99 | a guard kept between entries held an `UnsafeWorldCell` from an earlier `&mut World` borrow, invalid under the next borrow (reasoned); and a `Cell` for it made the guard invariant in `'w` (a compile error) | `GuardCache` rebinds the cell per entry; stored as `'static`, read back as `'w` | §0 |
| 100 | a finaliser can run inside any Lua allocation of an erased call, while Rust holds `&mut` to the state (reasoned) | the release queue in its own allocation, passed to the finaliser by address | A.4 |
| 101 | a store to a variant field (`t.shape.Point = v`) through the typed path would write a payload without changing the tag (prototype) | never typed: refused in the prototype, erased in the design | A.3 |
