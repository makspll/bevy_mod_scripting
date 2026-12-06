# 01 Allocator

Concept A.4 of [the core design](2-luajit_core.md). `ReflectReference` becomes `Copy`, so it can't own an `Arc`; the
allocator owns values instead, in generational slots with a strong count.

## Before and after
```rust
// before: the id owns the value; dropping the last reference drops it
pub struct ReflectAllocationId { value: Arc<dyn AllocatedValue> }

// after: the id is plain data; a stale id is an error (I5)
#[repr(C)] #[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct AllocationId { index: u32, generation: u32 }
```

## Types
```rust
struct Slot {
    generation: u32,                         // bumped on free: invalidates every copy of the old id
    strong: AtomicU32,                       // atomic: retains from parallel script systems (decrements: the queue drain)
    claims: SharedClaims,                    // access claims, as today
    value: Option<Box<dyn PartialReflect>>,  // an owned value, or a ParsedPath for a dynamic path (R2)
}

pub struct ReflectAllocator {
    slots: Vec<Slot>,
    free: Vec<u32>,
}
```

## Methods
```rust
impl ReflectAllocator {
    /// strong == 0 ("floating"): recorded in the current EntryFrame, which frees it on drop unless something retained it.
    pub fn allocate(&mut self, frame: &mut EntryFrame, value: Box<dyn PartialReflect>) -> AllocationId;

    pub fn retain(&self, id: AllocationId);    // strong += 1, under the read lock; never from a finaliser
    /// Pushes `id` onto a lock-free queue and touches nothing else: called from `ffi.gc` finalisers, which run inside
    /// any Lua allocation (possibly while Rust holds `&mut self`), and from `StrongRef::drop` on any thread.
    pub fn release(id: AllocationId);

    /// A stale generation is InteropError::GarbageCollectedAllocation.
    pub fn get_ptr(&self, id: AllocationId) -> Result<*mut dyn PartialReflect, InteropError>;

    /// Applies queued releases; frees retained slots whose count reached 0. Called with `&mut self` outside Lua,
    /// e.g. when an EntryFrame drops. Never frees a floating slot: those belong to their frame (R4).
    pub fn drain_releases(&mut self);

    /// EntryFrame::drop: frees each id still at strong == 0; skips ids whose generation moved (already freed).
    pub fn free_if_unretained(&mut self, ids: &[AllocationId]);

    fn free(&mut self, id: AllocationId) {
        let slot = &mut self.slots[id.index as usize];
        slot.value = None;
        slot.generation += 1;
        self.free.push(id.index);
    }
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
```
```lua
-- every reference with an Owned base or a Dynamic path, including derived ones (R7)
local function push_counted(bytes)
  local ref = REF_CT(bytes)                -- the only way to build this ctype; scripts can't
  C.bms_retain_ref(ref)                    -- cost: a C call
  return ffi.gc(ref, C.bms_release_ref)    -- cost: a finaliser; the cdata can no longer be sunk
end
```
Component, resource and query references with static paths skip both: the world owns their values.

```rust
// Rust → Lua moves the count instead of retain + release
fn push(value: StrongRef) -> Cdata { let r = ManuallyDrop::new(value).0; new_cdata_with_gc(r) }
```

## Lifecycle
```lua
local v = Thing.new()       -- allocate: count 0 → push_counted → 1
local w = v.inner           -- derived, same slot → 2
v = nil; collectgarbage()   -- release queued; at the next drain → 1
w = nil; collectgarbage()   -- release queued; at the next drain → 0: freed, generation + 1; any id copy left in Rust now errors
```
Owned values are written in place (`try_apply`), never re-boxed: Lua caches hold the `Box`'s address.
