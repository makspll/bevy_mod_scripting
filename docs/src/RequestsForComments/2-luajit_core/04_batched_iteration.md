# 04 Batched iteration

Implementation reference for [C](2-luajit_core.md#c-batched-iteration). The main RFC explains why; this page shows
today's query path next to the new one, the key steps only.

## Before
Rust collects every match into a list of results; each component is a `ReflectReference` with nothing cached:
```rust
// bevy_mod_scripting_bindings/src/query.rs, ScriptQueryBuilder::result_for (abridged)
let passes = self.added.iter().all(|c| ticks(c).is_some_and(|t| t.is_added(last_run, this_run)))
    && self.changed.iter().all(|c| ticks(c).is_some_and(|t| t.is_changed(last_run, this_run)));
let components = self.components.iter().map(|c| ReflectReference::new_component_ref_by_id(entity.id(), ..)).collect();
Some(ScriptQueryResult { entity: entity.id(), components })
```
`iter()` hands Lua a Rust closure. Every row is a C to Rust call, and every field access on a row is another one:
```lua
for e, t in world.query():component(Transform):iter() do   -- per row: 1 C to Rust call, a ScriptValue tuple
  t.translation.x = 5                                       -- per row: 2 more (claim, look up, walk, release)
end
```
Nothing compiles: the trace stops at the first call.

## After
Rust does the claiming, filtering and address lookup once per table, and writes plain pointers into a buffer the
`EntryFrame` owns. Lua walks the buffer.

### Rust: fill one table
```rust
#[repr(C)] pub struct Batch { epoch: u64, len: u32, entities: *const Entity, terms: [TermSlot; 0] }
#[repr(C)] pub struct TermSlot { addresses: *const *mut u8, ticks: *const *mut Tick, template: ReflectReference }

/// C call (FFI). Fills `buf` with the next table that has matching rows; null when the query is exhausted.
/// Runs no hooks, observers or script code, so it never re-enters Lua (JIT rule).
extern "C" fn bms_query_next(state: &LuaState, query: QueryId, buf: *mut Batch) -> *mut Batch {
    catch_panic(|| {
        let frame = state.current_frame()?;              // the buffer belongs to this entry (R4)
        let q = &frame.queries[query];                   // ScriptQueryBuilder compiled once: QueryState + terms
        let grant = q.claim(frame.world())?;             // per term: write checks first, else read (F1); released when it drops (I2)
        let buf = frame.batch_buffer(query);             // one per iterator (C)
        buf.clear();
        while buf.is_empty() {
            let Some(table) = q.next_table() else { return null };
            for entity in table.entities() {
                if !q.passes_filters(entity, state.last_run(), state.this_run()) { continue }   // as result_for today
                buf.entities.push(entity.id());
                for (term, slot) in q.terms.iter().zip(buf.terms_mut()) {
                    slot.addresses.push(entity.ptr(term.id).unwrap_or(null_mut()));   // null: absent Option<&T>
                    if grant.writable(term) { slot.ticks.push(entity.changed_tick_ptr(term.id)) }
                }
            }
        }
        buf.as_batch(state.epoch.load(Relaxed))           // stamped with the entry's epoch (I1)
    })
}
```
What moved where:
| concern | before | after |
|---|---|---|
| `Changed`/`Added` | `result_for`, per row | same check, at fill (U5) |
| optional terms | `None` in `components` | null address, `nil` in Lua |
| sparse-set vs table storage | `ReflectReference` resolves per access | `entity.ptr` per row: Lua sees one shape (C2) |
| write permission | claimed on every access | decided once per term; a tick pointer is the grant (F1) |
| staleness | re-resolved on every access | one epoch check per row (I1) |

### Lua: walk the buffer
Plain prelude Lua; the only C call is the refill at a table boundary, which LuaJIT compiles as a side exit:
```lua
local function query_iter(q)                         -- q: a compiled query id
  local batch = C.bms_query_next(STATE, q, nil)
  local epoch = batch ~= nil and batch.epoch         -- copied while the buffer is known to be alive
  local row = -1
  return function()
    if batch == nil then return nil end
    if EPOCH[0] ~= epoch then error("query iterator used after a structural change or outside its callback") end
    row = row + 1
    if row >= batch.len then                         -- next table: same buffer, refilled
      batch = C.bms_query_next(STATE, q, batch)
      if batch == nil then return nil end
      row = 0
    end
    return row_values(batch, row, epoch)             -- per term: C's make_iter body (REF_CT copy, stamp the cache)
  end
end
```
```lua
for e, t in query(Transform) do t.translation.x = 5 end   -- per row, compiled: 1 epoch compare, 1 f32 store, 1 tick store
```
