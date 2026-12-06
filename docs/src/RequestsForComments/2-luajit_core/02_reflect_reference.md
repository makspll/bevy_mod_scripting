# 02 ReflectReference: `Copy`, `repr(C)`, with an inline address cache

Part of [the core design](2-luajit_core.md), concepts A.2, A.3 and A.5. Ownership is in
[01 Allocator](01_allocator.md).

**Choice:** keep `ReflectReference` as the one reference type for every tier, but make it plain data that LuaJIT holds as
cdata. The resolved address is cached inside it, so a field access with current epochs is a load, not a Rust call.

## Today vs new
```rust
// today: heap-backed, not Copy, userdata in Lua
pub struct ReflectReference { base: ReflectBaseType, reflect_path: ParsedPath }
// new
#[repr(C)] #[derive(Clone, Copy)]
pub struct ReflectReference {
    pub cache: AddressCache,   // first: the only part Lua reads. Ignored by Eq/Hash
    pub base: ReflectBase,     // identity: opaque bytes to Lua
    pub type_index: u32,       // interned TypeId of the value at the end of the path
    pub flags: u32,            // READ_ONLY: resolved under read-only access; writes go to the erased path
    pub path: PathRef,         // static (interned) or dynamic (counted slot)
}
```

## Structs
```rust
#[repr(C)] #[derive(Clone, Copy)]
pub struct AddressCache {
    address: usize,        // 0 = empty; end of the stable prefix of `path`
    changed_tick: usize,   // &mut Tick to bump on writes (0 for owned values)
    structural: u64,       // epochs at the time of resolving (invariant I1)
    context: u64,
    variant: u32,          // expected enum tag at `address`, NO_GUARD otherwise
}

#[derive(Clone, Copy)]
pub enum ReflectBase {
    Component(Entity, ComponentId),
    Resource(ComponentId),
    Owned(AllocationId),                 // was Arc
    Asset(UntypedAssetId, ComponentId),  // was a strong handle; now weak, a StrongRef upgrades it
}

#[derive(Clone, Copy)]
pub enum PathRef {
    Static(PathId),          // struct-shaped: interned forever, bounded by the shapes of types
    Dynamic(AllocationId),   // has a runtime key: a ParsedPath in a counted allocator slot
}
#[derive(Clone, Copy)] pub struct PathId(u32);
pub struct PathTable { paths: Vec<Interned>, lookup: HashMap<(PathId, Access), PathId> }   // static paths only
struct Interned { parsed: ParsedPath, stable_prefix: u16, stable_offset: usize, guard: Option<Guard> }
```
`stable_prefix` / `stable_offset` are computed once per path: how many steps the cache covers and the byte offset they add.
A dynamic step (`list[i]`, `map["k"]`) turns the path into a `PathRef::Dynamic`; the slot is held like an owned value
(retained by every Lua cdata and `StrongRef` holding it) and freed with the last one.

## Core methods
```rust
impl ReflectReference {
    /// Full resolve: claim, base → pointer, walk the stable prefix. Refreshes `cache`.
    pub fn resolve(&mut self, world: &WorldGuard) -> Result<*mut u8, InteropError>;

    /// Cached address if the epochs are current, else `resolve`.
    pub fn address(&mut self, world: &WorldGuard) -> Result<*mut u8, InteropError> {
        if self.cache.is_current(world) { Ok(self.cache.address as _) } else { self.resolve(world) }
    }

    /// Child reference. Stable step: cache = parent + offset. Unstable step: cache emptied.
    pub fn push_path(self, access: Access, paths: &mut PathTable) -> ReflectReference;

    /// Erased tier: start from `address()`, walk the unstable suffix via reflection, hand out `&mut dyn PartialReflect`.
    pub fn with_reflect_mut<O>(&mut self, world: &WorldGuard, f: impl FnOnce(&mut dyn PartialReflect) -> O)
        -> Result<O, InteropError>;
}
```

## Lua side
```lua
ffi.cdef[[
  typedef struct { uintptr_t address, changed_tick; uint64_t structural, context; uint32_t variant; } AddressCache;
  typedef struct { AddressCache cache; uint8_t identity[N]; } ReflectReference;  // N, offsets checked at startup
]]
mt.__index = function(r, k)
  local field = FIELDS[type_index(r)][k]               -- { offset, ctype } for fields with a layout (concept B)
  local c = r.cache
  if field and c.address ~= 0 and c.structural == STRUCTURAL[0] and c.context == CONTEXT[0] then
    return ffi.cast(field.ptr, c.address + field.offset)[0]   -- typed tier: one load
  end
  return erased_get(r, k)                              -- erased tier, a C to Rust call: refreshes r.cache in place
end
```
Rust reads one back with no decoding: `*(lua_topointer(l, idx) as *const ReflectReference)`.

## Which steps extend the cache
| step | cache |
|---|---|
| struct / tuple field, fixed array element | `address + offset` |
| enum payload, enum has an overlay | stops at the enum, `variant = tag`; each access compares the tag (mismatch → error) |
| `Vec` index, map key, `Box`, enum without overlay | stops; rest walked by reflection each access |

## Decisions
- **R2**: static paths interned, dynamic paths in counted slots.
- **R3**: weak asset ids; an unloaded asset is an access error unless a `StrongRef` keeps it.
- **R5**: one generic ctype dispatching on `type_index`, as above; read-only is the `READ_ONLY` flag.
- **R6**: caches are filled lazily, on first access.
- **D2**: write-through: reading a native field through a reference gives a reference (see the main RFC, A.7).
