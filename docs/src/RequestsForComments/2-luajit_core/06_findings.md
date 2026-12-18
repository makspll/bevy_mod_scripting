# 06 Findings

Part of [RFC 2](2-luajit_core.md). History, not specification: every rule is stated in the RFC section named in
*where*; "finding N" in the RFC refers to this table. Twenty review rounds plus two external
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
