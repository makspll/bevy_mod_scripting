# 01 Allocator: generational slots + strong counts

Part of [the core design](2-luajit_core.md), concept A.4.

**Choice:** `ReflectReference` becomes `Copy`, so it can no longer own an `Arc`. Ownership moves into the allocator:
each slot carries a generation (so a stale id is an error, not UB) and a strong count (so values die when the last
holder lets go).

## Today vs new
```rust
// today
pub struct ReflectAllocationId { value: Arc<dyn AllocatedValue> }   // the id owns the value
// new
#[repr(C)] #[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct AllocationId { index: u32, generation: u32 }             // plain data, fits in cdata
```

## Structs
```rust
struct Slot {
    generation: u32,
    strong: AtomicU32,                       // atomic: scripts can run in parallel systems
    born: u64,                               // sweep tick when allocated
    claims: SharedClaims,                    // access claims, as today
    value: Option<Box<dyn PartialReflect>>,  // None = free
}

pub struct ReflectAllocator {
    slots: Vec<Slot>,
    free: Vec<u32>,
    sweep_mark: u64,
}
```

## Core methods
```rust
impl ReflectAllocator {
    /// New value, strong == 0 ("floating"). Someone must retain it before the next sweep.
    pub fn allocate(&mut self, value: Box<dyn PartialReflect>) -> AllocationId;

    pub fn retain(&self, id: AllocationId);          // strong += 1
    pub fn release(&self, id: AllocationId);         // strong -= 1; at 0 → free(id)

    /// Stale generation → InteropError::GarbageCollectedAllocation (invariant I5)
    pub fn get_ptr(&self, id: AllocationId) -> Result<*mut dyn PartialReflect, InteropError>;

    /// Frees floating slots: strong == 0 && born < sweep_mark. Then sweep_mark = now.
    pub fn sweep(&mut self);

    fn free(&mut self, id: AllocationId) {
        let slot = &mut self.slots[id.index as usize];
        slot.value = None;
        slot.generation += 1;                        // every outstanding copy of `id` is now stale
        self.free.push(id.index);
    }
}
```
`born` keeps the sweep from freeing a value created in the current call that hasn't reached its holder yet.

## Holders: one count each
```rust
pub enum ScriptValue { .., Reference(StrongRef), .. }

pub struct StrongRef(ReflectReference);
// retains/releases whatever the reference holds: an Owned base, a Dynamic path slot, an asset's strong handle (R3)
impl Clone for StrongRef { fn clone(&self) -> Self { retain_all(&self.0); Self(self.0) } }
impl Drop  for StrongRef { fn drop(&mut self)      { release_all(&self.0) } }
impl StrongRef { pub fn get(&self) -> ReflectReference { self.0 } }   // Copy, valid for this call
```
```lua
-- every reference with an Owned base or a Dynamic path pushed into Lua, including derived ones (v.inner)
local function push_counted(bytes)
  local ref = ffi.new(REF_CT, bytes)           -- the only constructor of this ctype; never exposed to scripts
  C.bms_retain_ref(ref)                        -- base slot and/or path slot
  return ffi.gc(ref, C.bms_release_ref)        -- C function as finaliser
end
```
Component, resource and asset references with static paths have no count and no finaliser: the world owns them.
Derived references always count (R7), so none fails because the GC collected its root. Only owned values of non-native
types and dynamic paths pay, both on the erased path already; native values are by-value cdata, never slots.

Dynamic paths (`list[i]`, `map["k"]`) use the same slots: a `ParsedPath` stored as the slot's value (R2).

## Lifecycle
```lua
local v = Thing.new()   -- allocate (0, floating) → push_counted retains → 1
local w = v.inner       -- derived cdata, same id → 2
v = nil; collectgarbage()  -- → 1, w keeps it alive
w = nil; collectgarbage()  -- → 0 → free, generation += 1
```
```rust
// Rust → Lua: move the count instead of retain + release
fn push(value: StrongRef) -> Cdata { let r = ManuallyDrop::new(value).0; new_cdata_with_gc(r) }
```

## Decisions
- **R2**: dynamic paths live in counted slots.
- **R3**: asset references are weak; a `StrongRef` retains a strong handle in a counted handle table.
- **R4**: `sweep` runs at the end of each callback.
- **R7**: derived references from owned values take a count each.
