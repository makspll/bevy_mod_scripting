# 01 Allocator

Implementation reference for [A.4 Ownership](2-luajit_core.md#a4-ownership) and the `EntryFrame` of
[§0 Epochs](2-luajit_core.md#epochs). The main RFC explains why; this page lists every type and method, and the
invariant each one upholds.

## Types
```rust
#[repr(C)] #[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct AllocationId { index: u32, generation: u32 }

struct Slot {
    generation: u32,                         // bumped on free: invalidates every copy of the old id (I5)
    strong: AtomicU32,                       // retains from parallel script systems; decrements only in drain_releases
    claims: SharedClaims,                    // access claims, as today
    value: Option<Box<dyn PartialReflect>>,  // an owned value, or a ParsedPath for a dynamic path (R2)
}

pub struct ReflectAllocator {
    slots: Vec<Slot>,
    free: Vec<u32>,                          // indices whose generation is below u32::MAX
}

struct EntryFrame<'a> {
    state: &'a LuaState,
    outer_context: Option<u64>,              // Some when nested in another entry of this state
    floating: Vec<AllocationId>,             // slots this entry allocated with strong == 0
    batches: Vec<BatchBuffer>,               // query batches made in this entry (C)
}
```
The release queue is lock-free and reachable without the allocator, since `release` takes no `self`. Whether it's a
static or found through the state is open.

## `ReflectAllocator`
```rust
impl ReflectAllocator {
    /// strong = 0 ("floating"); the id is pushed to `frame.floating`.
    /// Upholds: the frame that allocated it is the only one that may free it unretained (R4).
    pub fn allocate(&mut self, frame: &mut EntryFrame, value: Box<dyn PartialReflect>) -> AllocationId;

    /// strong += 1 under the read lock. Aborts on overflow, like Arc.
    /// Called by push_counted and StrongRef::clone; never from a finaliser.
    pub fn retain(&self, id: AllocationId);

    /// Pushes `id` onto the release queue and touches nothing else.
    /// Upholds I2/I5: callable from ffi.gc finalisers, which run inside any Lua allocation (possibly while Rust holds
    /// `&mut self`), and from StrongRef::drop on any thread (possibly while `slots` reallocates).
    pub fn release(id: AllocationId);

    /// Err(InteropError::GarbageCollectedAllocation) if the generation doesn't match (I5).
    pub fn get_ptr(&self, id: AllocationId) -> Result<*mut dyn PartialReflect, InteropError>;

    /// Applies queued releases: decrements, frees retained slots that reach 0.
    /// Requires `&mut self` outside Lua (e.g. in EntryFrame::drop). Never frees a floating slot: only a slot that was
    /// retained can reach 0 here, and its holders are gone.
    pub fn drain_releases(&mut self);

    /// Frees each id still at strong == 0. Skips ids whose generation moved (already freed).
    /// Called only by EntryFrame::drop with that frame's own `floating`.
    pub fn free_if_unretained(&mut self, ids: &[AllocationId]);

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
    /// One per entry into script code: callbacks, top-level code on load and reload, nested callbacks.
    /// Err if the world's StructuralEpoch isn't the one this state's prelude reads (I1).
    pub fn new(state: &'a LuaState, world: &World) -> Result<Self, InteropError> {
        if !Arc::ptr_eq(&world.resource::<StructuralEpoch>().0, &state.epoch) { return Err(..) }
        let outer_context = state.in_entry().then(|| state.context.load(Relaxed));
        state.context.store(NEXT_CONTEXT.fetch_add(1, Relaxed), Relaxed);
        Ok(Self { state, outer_context, floating: Vec::new(), batches: Vec::new() })
    }
}
impl Drop for EntryFrame<'_> {
    /// Runs on return, error and panic.
    fn drop(&mut self) {
        let allocator = self.state.allocator_mut();
        allocator.drain_releases();
        allocator.free_if_unretained(&self.floating);   // only this frame's slots
        self.state.context.store(self.outer_context.unwrap_or_else(fresh_context), Relaxed);
    }   // batches drop here, after the context moved: iterators fail before reading them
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

/// Rust → Lua moves the count instead of retain + release.
fn push(value: StrongRef) -> Cdata { let r = ManuallyDrop::new(value).0; new_cdata_with_gc(r) }
```
```lua
-- every reference with an Owned base or a Dynamic path, including derived ones (R7)
local function push_counted(bytes)
  local ref = REF_CT(bytes)                -- the only way to build this ctype; scripts can't
  C.bms_retain_ref(ref)                    -- cost: a C call; before ffi.gc, so a failure leaks, never double-frees
  return ffi.gc(ref, C.bms_release_ref)    -- cost: a finaliser; the cdata can no longer be sunk
end
```
Component, resource and query references with static paths skip both: the world owns their values.

`bms_retain_ref` and `bms_release_ref` are `extern "C"` and catch panics.

## Writing owned values
```rust
/// erased_set or an erased function replacing a whole owned value.
/// Upholds I1: writes into the existing Box (try_apply); references derived from it cache addresses inside it.
fn replace_owned(slot: &mut Slot, value: &dyn PartialReflect) -> Result<(), InteropError>;
```

## Native values in erased calls
```rust
/// An erased call receiving a native cdata: copy its bytes into a floating slot of the current frame (R1).
/// For `&mut`, copy the slot back into the cdata after the call; refuse a const copy (A.2).
fn native_arg(frame: &mut EntryFrame, cdata: *mut u8, ctype: CtypeEntry, by_mut: bool) -> Result<AllocationId, InteropError>;
```

## Lifecycle
```lua
local v = Thing.new()       -- allocate: count 0, in the frame's floating list → push_counted → 1
local w = v.inner           -- derived, same slot → 2
v = nil; collectgarbage()   -- release queued; at the next drain → 1
w = nil; collectgarbage()   -- release queued; at the next drain → 0: freed, generation + 1; any id copy left in Rust now errors
```

## Tests
- A finaliser that runs during a C to Rust call holding `&mut ReflectAllocator` only enqueues.
- A nested entry's drop leaves the outer entry's floating slots alive; parallel entries on two threads don't free each
  other's.
- A stale id is `GarbageCollectedAllocation`; a retired index is never reused.
- `Thing.new().inner` survives a forced GC between the two steps.
