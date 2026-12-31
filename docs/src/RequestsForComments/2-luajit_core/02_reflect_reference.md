# 02 ReflectReference

Implementation reference for [A.2–A.7](2-luajit_core.md#a-references); ownership is in
[01 Allocator](01_allocator.md). The main RFC explains why; this page lists every type, method and runtime function,
and the invariant each one upholds.

## Before → after
```rust
// before (reference.rs): heap-backed, so Lua holds it as userdata and every access is a C to Rust call
#[derive(Clone)]
pub struct ReflectReference { pub base: ReflectBaseType, pub reflect_path: ReferencePath /* Vec<ReferencePart> */ }
pub enum ReflectBase { Component(Entity, ComponentId), Resource(ComponentId),
                       Owned(ReflectAllocationId /* Arc */), Asset(UntypedHandle /* strong */, ComponentId) }

// after: plain bytes, so Lua holds it as cdata and a current cache is used without any call
#[repr(C)] #[derive(Clone, Copy)]
pub struct ReflectReference { pub cache: AddressCache, pub type_index: u32, pub base: ReflectBase, pub path: PathRef }
```
| part | before | after | why |
|---|---|---|---|
| path | `Vec<ReferencePart>` per reference | `PathRef`: an interned id, or a counted slot for runtime keys | `Copy`; stable paths get a fixed offset (A.3) |
| owned base | `Arc` | `AllocationId` (index + generation) | `Copy`; a stale id is an error (I5) |
| asset base | strong handle | weak id; a `StrongRef` holds the strong handle | `Copy` (R3) |
| address | none: every access resolves | `AddressCache`: address, tick pointer, epoch | typed loads and stores (I1, F1) |
| type | from the base and path, per access | `type_index`, read by Lua | metamethods dispatch without a call (R5) |

An access, before and after:
```rust
// before: every access, in a C to Rust call
r.with_reflect_mut(world, |v| v.set(value))      // claim, base → pointer, walk the path, operate, release
// after: Rust only on the slow path; the fast path is Lua's `writable(c)` then one store
let at = r.address(world)?;                       // cache current → no claim; else resolve: claim, walk, release (I2)
```

```rust
#[repr(C)] #[derive(Clone, Copy)]
pub struct ReflectReference {
    pub cache: AddressCache,   // read by Lua; ignored by Eq and Hash
    pub type_index: u32,       // read by Lua: interned TypeId of the value at the end of the path
    pub base: ReflectBase,     // opaque to Lua
    pub path: PathRef,         // opaque to Lua
}

#[repr(C)] #[derive(Clone, Copy)]
pub struct AddressCache {      // also the grant (F1): written and copied only as a whole
    address: usize,            // 0 = erased; else the value's own address (the whole path is stable or guarded)
    changed_tick: usize,       // 0 = no typed stores; else the &mut Tick they write
    epoch: u64,                // the state's epoch when resolved
}

#[repr(C, u8)] #[derive(Clone, Copy)]
pub enum ReflectBase {
    Component(Entity, ComponentId),
    Resource(ComponentId),
    Owned(AllocationId),                 // never cached (R11)
    Asset(UntypedAssetId, ComponentId),  // weak; a StrongRef upgrades it; never cached
}

#[repr(C, u8)] #[derive(Clone, Copy)]
pub enum PathRef {
    Static(PathId),          // struct-shaped: interned forever
    Dynamic(AllocationId),   // has a runtime key: a ParsedPath in a counted slot
}

#[derive(Clone, Copy)] pub struct PathId(u32);
pub struct PathTable { paths: Vec<Interned>, lookup: HashMap<(PathId, Access), PathId> }   // static paths only
struct Interned {
    parsed: ParsedPath,
    stable: bool,            // every step stable or guarded: only then is `address` ever filled (A.3)
    offset: usize,           // the byte offset the steps add, when `stable`
    guards: Vec<Guard>,      // B.1; one per enum field on the path, outermost first
}

pub struct CtypeTable { by_id: HashMap<u16, CtypeEntry> }   // per lua_State (SF1)
pub struct CtypeEntry { type_id: TypeId, type_index: u32, is_const: bool, is_reference: bool }
```

## Methods
```rust
impl ReflectReference {
    /// Claim, base → pointer, walk the path; refreshes `cache` as a whole (F1). Tries the write checks first
    /// (claim_write_access + check_archetype_access(write)), else claims read:
    ///   component/resource, stable path, write checks pass, mutable → address, changed_tick
    ///   component/resource, stable path, otherwise                  → address, changed_tick = 0
    ///   unstable path, owned, asset                                  → address = 0, changed_tick = 0
    /// Upholds I2: the claim is released before returning; only the address is kept.
    pub fn resolve(&mut self, world: &WorldGuard) -> Result<*mut u8, InteropError>;

    /// The cached address if the epoch is current, else `resolve`. Still claims (A.7).
    pub fn address(&mut self, world: &WorldGuard) -> Result<*mut u8, InteropError>;

    /// Child reference. Stable or guarded step on a stable path: cache = parent's + offset, guards appended.
    /// Unstable step: PathRef::Dynamic (a ParsedPath in a new slot, count 1); cache empty.
    /// Returns a StrongRef so the dynamic slot's count has a holder (R10); free for static paths.
    pub fn push_path(&self, access: Access, paths: &mut PathTable, allocator: &mut ReflectAllocator) -> StrongRef;

    /// Erased tier: claim, start from the base, walk the whole path through reflection.
    pub fn with_reflect_mut<O>(&mut self, world: &WorldGuard, f: impl FnOnce(&mut dyn PartialReflect) -> O)
        -> Result<O, InteropError>;
}
```

## Reading cdata from Rust
```rust
/// Every C to Rust call that receives a cdata goes through this (erased_get, erased_set, FromScript).
/// Upholds I4 (SF1): the ctype id is checked before a byte is read.
/// Upholds I2: the caller copies out; it never holds &mut into the cdata.
unsafe fn read_cdata(l: *mut lua_State, idx: c_int, state: &LuaState, want: TypeId, by_mut: bool)
    -> Result<(*mut u8, CtypeEntry), InteropError>
{
    if lua_type(l, idx) != LUA_TCDATA { return Err(..) }
    let payload = lua_topointer(l, idx) as *mut u8;
    let id = *(payload.sub(CTYPEID_OFFSET) as *const u16);   // 6 with GC64, 2 without; probed at startup
    let entry = state.ctypes.get(id)?;
    if entry.type_id != want || (by_mut && entry.is_const) { return Err(..) }
    Ok((payload, entry))
}

/// The only write Rust makes into a reference cdata: the whole cache, grant included, as the call's last step.
unsafe fn write_cache(payload: *mut ReflectReference, cache: AddressCache);

fn erased_get(r: &mut ReflectReference, key: ScriptValue) -> Result<ScriptValue, InteropError>;
fn erased_set(r: &mut ReflectReference, key: ScriptValue, value: ScriptValue) -> Result<(), InteropError>;
// both: arguments converted before the claim (Soundness); r is a copy; write_cache at the end
```

## Lua declarations
```lua
ffi.cdef[[
typedef struct { uintptr_t address, changed_tick; uint64_t epoch; } AddressCache;
typedef struct { const uint64_t __b0, __b1, /* ... */ __bW; } ReflectReference;   // public: const scalars only
typedef struct { AddressCache cache; uint32_t type_index; uint8_t identity[N]; } ReflectReferenceView;
]]
local VIEW   = ffi.typeof("ReflectReferenceView*")   -- upvalue; slow path only: a cast keeps r from being sunk
local REF_CT = ffi.metatype("ReflectReference", { __index = index, __newindex = newindex })
-- fast paths read the words (r.__b0 address, r.__b2 epoch, ...) and build references with one REF_CT(...) call (A.2)
```

## Runtime functions
All are prelude locals. Each upholds I3 by never returning a ctype, view or pointer, and each that casts to `VIEW`
starts with `istype(REF_CT, r)`. Lua never writes `address` or `changed_tick` except by copying a parent's cache
(`child`) or the batch's (C).

| function | does | upholds |
|---|---|---|
| `current(c)` | `c.address ~= 0 and c.epoch == EPOCH[0]` | I1; typed reads |
| `writable(c)` | `c.changed_tick ~= 0 and current(c)` | I1, F1; typed stores |
| `check_guards(v, field)` | per guard: load the tag bytes at `address + guard.offset` as the tag's one leaf type, compare; error on mismatch | I1 (enum steps) |
| `child(r, field)` | `REF_CT(r)`, then `cache.address += field.offset`, interned path extended with the field's guards; `derive_counted` if `r` is counted (R7) | I1, I5 |
| `value_of(x, field)` | `x`'s `type_index` must equal the field's, guards checked; `current` → typed leaf loads, else `erased_get` | I1, I4; runs before the target's `writable` (A.6) |
| `store_self(r, value)` | `r` a value: leaf stores; `r` a reference: `newindex`'s path for the whole value | I1, I4, F1 (D.2) |
| `index(r, k)` | A.5 | I1, F1 |
| `newindex(r, k, x)` | A.6 | I1, I2, I4, F1 |
| `push_ref(bytes, counted)` | `REF_CT(bytes)`, finaliser if counted; held by Rust as a registry reference | I3, I5 |
| `patch_entity(v, e)` | one store of `e` at the entity offset inside `identity` | — |

`FIELDS[type_index]` exists for every type index (empty for non-native types). An entry is
`{ offset, ptr_ct, reference, guards, store, ct }`; `guards`, `store` and the loads in `value_of` are printed from
the type's access plan ([L8](2-luajit_core.md#b1-scalar-only-ctypes)).

## Startup checks
Each refuses to start on mismatch:
- `W`, `N` and every field offset of `ReflectReferenceView` against Rust's `offset_of!`.
- The entity offset inside `identity` for `patch_entity`.
- `CTYPEID_OFFSET`: a probe cdata's header id equals `tonumber(ffi.typeof(probe))`.
- `lua_topointer` on a known `Vec3` returns its payload, not the object header.

## Tests
- `r.cache`, `r.__bms`, `(r.__b0 + 1)` and `r.__b0 = 1` from a script: errors or numbers, never a store.
- `world.despawn(pos)` with a `Vec3`, a `const` copy as `&mut`, an `int64` literal as a reference: refused.
- `path.points[3].x = 5` on a `Vec<Vec3>`: erased, never a typed store.
- `r.f = r` and an argument table whose `__index` reads `r`: no aliasing (run under Miri where possible).
- A stale reference re-resolves; a reference stashed in a global errors or re-resolves in the next callback.
- Grants: a reference read first in a callback with write access is writable; in a read-only system it has
  `changed_tick = 0` and stores erased; read-only query, immutable component, owned and asset references never take a typed store; owned and asset
  references never fill `address`.
