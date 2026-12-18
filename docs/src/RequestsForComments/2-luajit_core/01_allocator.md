# 01 Allocator

Implementation reference for [A.4 Ownership](2-luajit_core.md#a4-ownership) and the `EntryFrame` of
[§0 Epochs](2-luajit_core.md#epochs). The main RFC explains why; this page lists every type and method, and the
invariant each one upholds.

## Before → after
**Owned values.** Today an owned value is an `Arc` inside the reference, so the reference can't be `Copy` and Lua
holds it as userdata; the value is freed when the last clone drops (allocator.rs):
```rust
#[derive(Clone)]
pub struct ReflectAllocationId { value: Arc<dyn AllocatedValue> }   // claims: WorldAccessRange::External
```
After, the reference holds a `Copy` id into a slot table, and counts move to explicit holders:
```rust
pub struct AllocationId { index: u32, generation: u32 }   // a stale copy is an error, never UB (I5)
pub struct StrongRef(ReflectReference);                    // Rust's holder: retain on clone, release on drop
// Lua's holder: an ffi.gc finaliser on the cdata, which only enqueues the release
```
| concern | before | after |
|---|---|---|
| who keeps a value alive | each `Arc` clone | a count per slot; holders are `StrongRef`s and finalised cdata (R10) |
| freeing | the last `Arc` drop, anywhere | `drain_releases`, only at the outermost `EntryFrame` drop (A.4) |
| a reference outliving its value | impossible (it owns an `Arc`) | an error via the generation (I5) |

**Entries.** Today Rust calls into Lua directly, for callbacks and for Lua functions it holds
(`script_value.rs`, `called.call(..)`), and nothing needs to happen around the call: every access re-claims. After,
every entry is an `EntryFrame`, because cached addresses must not survive into code that ran while Rust held a
borrow (I1, I2):
```rust
// before
called.call(args)
// after
let _frame = EntryFrame::new(state, this_run);   // fresh epoch, pushed on the thread's entry stack
called.call(args)                                // drop: restore or refresh the epoch; outermost drains releases
```

## Types
```rust
#[repr(C)] #[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct AllocationId { index: u32, generation: u32 }

struct Slot {
    generation: u32,                         // bumped on free: invalidates every copy of the old id (I5)
    strong: AtomicU32,                       // retains from parallel script systems; decrements only in drain_releases
    claims: SharedClaims,                    // access claims, as today; every access to an owned value is erased (R11)
    value: Option<Box<dyn PartialReflect>>,  // an owned value, or a ParsedPath for a dynamic path (R2)
}

pub struct ReflectAllocator {
    slots: Vec<Slot>,
    free: Vec<u32>,                          // indices whose generation is below u32::MAX
}

struct EntryFrame<'a> {
    state: &'a LuaState,
    outer: Option<(u64, Tick)>,              // the enclosing entry's epoch and THIS_RUN, when nested in this state
    batches: Vec<BatchBuffer>,               // query batches made in this entry (C)
}
```
The release queue lives in its own `Arc` allocation, reachable without the allocator or the state: `release` takes no
`self`, and the finaliser gets the queue's address (a finaliser can run while Rust holds `&mut` to the state, finding
100). The prototype's queue is a `Mutex<Vec<_>>`.

## `ReflectAllocator`
```rust
impl ReflectAllocator {
    /// strong = 1, held by the returned StrongRef (R10). Every count has a holder from the start: no floating slots,
    /// no sweep, and Rust may allocate outside any entry (a callback's payload).
    pub fn allocate(&mut self, value: Box<dyn PartialReflect>) -> StrongRef;

    /// strong += 1 under the read lock. Aborts on overflow, like Arc.
    /// Called by StrongRef::clone and when a derived counted reference is pushed; never from a finaliser.
    pub fn retain(&self, id: AllocationId);

    /// Pushes `id` onto the release queue and touches nothing else.
    /// Upholds I2/I5: callable from ffi.gc finalisers, which run inside any Lua allocation (possibly while Rust holds
    /// `&mut self`), and from StrongRef::drop on any thread (possibly while `slots` reallocates).
    pub fn release(id: AllocationId);

    /// Err(InteropError::GarbageCollectedAllocation) if the generation doesn't match (I5).
    pub fn get_ptr(&self, id: AllocationId) -> Result<*mut dyn PartialReflect, InteropError>;

    /// Applies queued releases: decrements, frees slots that reach 0, whose holders are all gone.
    /// Requires `&mut self` outside Lua and outside any erased call: only the outermost EntryFrame::drop calls it.
    pub fn drain_releases(&mut self);

    fn free(&mut self, id: AllocationId) {
        let slot = &mut self.slots[id.index as usize];
        slot.value = None;
        slot.generation += 1;
        if slot.generation < u32::MAX { self.free.push(id.index) }   // retired at u32::MAX: an old id never matches
    }
}
```

## `EntryFrame`
```rust
impl<'a> EntryFrame<'a> {
    /// One per entry into script code: callbacks, top-level code on load and reload, nested callbacks, and every call
    /// of a Lua function Rust holds (the DynamicScriptFunction wrapping it opens one).
    /// Pushes an EntryRecord so `structural_change` reaches this state (I1).
    pub fn new(state: &'a LuaState, this_run: Tick) -> Self {
        let outer = state.in_entry().then(|| (state.epoch.load(Relaxed), state.this_run.load(Relaxed)));
        state.epoch.store(fresh(), Relaxed);
        state.this_run.store(this_run, Relaxed);
        ENTRIES.with(|e| e.borrow_mut().push(EntryRecord { epoch: state.epoch.clone(), dirty: false }));
        Self { state, outer, batches: Vec::new() }
    }
}
impl Drop for EntryFrame<'_> {
    /// Runs on return, error and panic.
    fn drop(&mut self) {
        let record = ENTRIES.with(|e| e.borrow_mut().pop()).unwrap();
        match self.outer {
            Some((epoch, this_run)) => {
                if !record.dirty { self.state.epoch.store(epoch, Relaxed) }   // a structural change keeps the fresh one
                self.state.this_run.store(this_run, Relaxed)
            }
            None => {
                self.state.epoch.store(fresh(), Relaxed);
                // outermost only: a nested entry may run inside an erased call holding the read guard
                self.state.allocator_mut().drain_releases();
            }
        }
    }   // batches drop here, after the epoch moved: iterators fail before reading them
}
```

## Holders
```rust
pub enum ScriptValue { .., Reference(StrongRef), .. }

/// Retains and releases whatever the reference holds: an Owned slot, a Dynamic path slot,
/// or an asset's strong handle in the handle table (R3).
pub struct StrongRef(ReflectReference);
impl Clone for StrongRef { fn clone(&self) -> Self { retain_all(&self.0); Self(self.0) } }
impl Drop  for StrongRef { fn drop(&mut self)      { release_all(&self.0) } }
impl StrongRef { pub fn get(&self) -> ReflectReference { self.0 } }   // a Copy, valid for this call

/// Rust → Lua moves the count into the cdata: no retain, no release.
/// The C API can't create cdata, so this calls the prelude's `push_ref`, held as a registry reference.
fn push(lua: &Lua, value: StrongRef) -> mlua::Result<Value> {
    let r = ManuallyDrop::new(value).0;
    state.push_ref.call((bytes_of(&r), true /* counted: attach the finaliser */))
}
```
```lua
-- prelude; never reachable from scripts (SF3)
local function push_ref(bytes, counted)
  local ref = REF_CT(bytes)                -- the only way to build this ctype; scripts can't
  if counted then ref = ffi.gc(ref, C.bms_release_ref) end   -- the cdata can no longer be sunk
  return ref
end
-- a reference derived inside Lua from a counted one (v.inner) takes its own count first
local function derive_counted(bytes)
  local ref = REF_CT(bytes)
  C.bms_retain_ref(ref)                    -- before ffi.gc, so a failure leaks, never double-frees
  return ffi.gc(ref, C.bms_release_ref)
end
```
Component, resource and query references with static paths skip both: the world owns their values.

`bms_retain_ref` and `bms_release_ref` are `extern "C"` and catch panics.

## Native values in erased calls
```rust
/// An erased call receiving a native cdata (R1): copy its bytes into a temporary slot held by the returned StrongRef.
/// For `&mut`, the caller copies the slot back into the cdata after the call; a const copy is refused (A.2).
/// Dropping the StrongRef releases the slot unless the call kept a clone.
fn native_arg(allocator: &mut ReflectAllocator, cdata: *mut u8, ctype: CtypeEntry, by_mut: bool)
    -> Result<StrongRef, InteropError>;
```

## Lifecycle
```lua
local v = Thing.new()       -- allocate: a StrongRef, count 1 → push moves it into the cdata
local w = v.inner           -- derived, same slot → 2
v = nil; collectgarbage()   -- release queued; at the next drain → 1
w = nil; collectgarbage()   -- release queued; at the next drain → 0: freed, generation + 1; any id copy left in Rust now errors
```

## Tests
- A finaliser that runs during a C to Rust call holding `&mut ReflectAllocator` only enqueues.
- Parallel entries on two threads and nested entries never free each other's values; a temporary allocated outside
  any entry is freed when its `StrongRef` drops.
- A stale id is `GarbageCollectedAllocation`; a retired index is never reused.
- `Thing.new().inner` survives a forced GC between the two steps.
- A nested observer entry restores the outer epoch and `THIS_RUN`; one that despawns leaves the outer epoch fresh.
