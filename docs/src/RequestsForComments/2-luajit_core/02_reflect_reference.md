# 02 ReflectReference

Concepts A.2–A.6 of [the core design](2-luajit_core.md); ownership is in [01 Allocator](01_allocator.md).
`ReflectReference` stays the one reference type for every tier, but becomes plain data that LuaJIT holds as cdata,
with the resolved address cached inside.

## Before and after
```rust
// before: heap-backed, a userdata in Lua; every access resolves from scratch
pub struct ReflectReference { base: ReflectBaseType, reflect_path: ParsedPath }

// after: Copy, #[repr(C)], a cdata in Lua; an access with current epochs is a load
#[repr(C)] #[derive(Clone, Copy)]
pub struct ReflectReference {
    pub cache: AddressCache,   // read by Lua; ignored by Eq and Hash
    pub type_index: u32,       // read by Lua
    pub flags: u32,            // read by Lua: TYPED_READ, TYPED_WRITE (granted by the resolve, F1)
    pub base: ReflectBase,     // opaque to Lua
    pub path: PathRef,         // opaque to Lua
}
```

## Types
```rust
#[repr(C)] #[derive(Clone, Copy)]
pub struct AddressCache {
    address: usize,        // 0 = empty; end of the stable prefix of `path`
    changed_tick: usize,   // &mut Tick written on typed stores; only references with TYPED_WRITE have one
    structural: u64,       // epochs when resolved
    context: u64,
}                          // enum guards are part of the interned path, not the cache

#[repr(C, u8)] #[derive(Clone, Copy)]
pub enum ReflectBase {
    Component(Entity, ComponentId),
    Resource(ComponentId),
    Owned(AllocationId),                 // was an Arc
    Asset(UntypedAssetId, ComponentId),  // was a strong handle; a StrongRef upgrades it
}

#[repr(C, u8)] #[derive(Clone, Copy)]
pub enum PathRef {
    Static(PathId),          // struct-shaped: interned forever
    Dynamic(AllocationId),   // has a runtime key: a ParsedPath in a counted slot
}

#[derive(Clone, Copy)] pub struct PathId(u32);
pub struct PathTable { paths: Vec<Interned>, lookup: HashMap<(PathId, Access), PathId> }   // static paths only
struct Interned { parsed: ParsedPath, stable_prefix: u16, stable_offset: usize, guards: Vec<Guard> }   // Guard: B.1
```
`stable_prefix` and `stable_offset` are computed once per static path: how many steps the cache covers and the byte
offset they add.

## Methods
```rust
impl ReflectReference {
    /// Claim, base → pointer, walk the stable prefix; refreshes `cache`.
    pub fn resolve(&mut self, world: &WorldGuard) -> Result<*mut u8, InteropError>;

    /// The cached address if the epochs are current, else `resolve`.
    pub fn address(&mut self, world: &WorldGuard) -> Result<*mut u8, InteropError> {
        if self.cache.is_current(world) { Ok(self.cache.address as _) } else { self.resolve(world) }
    }

    /// Child reference: stable or guarded step → cache = parent + offset, guards appended to the interned path;
    /// dynamic step → PathRef::Dynamic with the parent's prefix.
    pub fn push_path(self, access: Access, paths: &mut PathTable, allocator: &ReflectAllocator) -> ReflectReference;

    /// Erased tier: start from `address()`, walk the rest of the path through reflection.
    pub fn with_reflect_mut<O>(&mut self, world: &WorldGuard, f: impl FnOnce(&mut dyn PartialReflect) -> O)
        -> Result<O, InteropError>;
}
```

## Lua side
```lua
ffi.cdef[[
typedef struct { uintptr_t address, changed_tick; uint64_t structural, context; } AddressCache;
typedef struct { const uint64_t __b0, __b1, /* ... */ __bW; } ReflectReference;   // public: const scalars only
typedef struct { AddressCache cache; uint32_t type_index, flags; uint8_t identity[N]; } ReflectReferenceView;
]]  -- W, N and every offset checked against Rust at startup
local VIEW   = ffi.typeof("ReflectReferenceView*")   -- runtime upvalue; ffi.cast(VIEW, r) costs nothing
local REF_CT = ffi.metatype("ReflectReference", { __index = index, __newindex = newindex })
```
Public named fields would bypass the metamethods (`r.cache.address = 0xdead`), and a public array allows pointer
arithmetic (`(r.__bms + 1e5)[0]`). See [A.2](2-luajit_core.md#a2-the-new-reflectreference) and
[Soundness](2-luajit_core.md#soundness).
```lua
local t = world.get_component(e, Transform)
local x = t.translation.x   -- current(t.cache): 3 loads + 3 compares (hoisted in call-free loops); then 1 load
t.scale.y = 2               -- same check, TYPED_WRITE check, 1 store + 1 tick store
local n = player.name       -- String is not native: erased_get, a C to Rust call
```
`__index` and `__newindex` are in the main RFC (A.5, A.6). Rust reads a reference back without decoding, once the
ctype id in LuaJIT's cdata header matches the state's table (SF1, A.2): it copies it out,
`*(lua_topointer(l, idx) as *const ReflectReference)`, and writes a refreshed cache back once at the end; it never
holds `&mut` into the cdata.
