//! LuaJIT query cursors: `query:iter()` snapshots the query once in Rust, and Lua makes each row from it (an `Entity`
//! value and views of components with an overlay), so loops over queries compile. See `make_iter` in view.lua.
//!
//! ```text
//! q:iter()           Lua override of `ScriptQueryBuilder.iter` (seeded into its method cache, see view.rs)
//!   query_cursor(q)  one C call: `world.query` -> QueryCursor { entities[], cells[row * width + column] }
//!   next row         Lua: an `EntityC` value from entities[i], a view per view cell (scalars only),
//!                    `cursor_reference` (C) per reference cell: components without an overlay
//! ```
//!
//! The rows are the snapshot `world.query` took, like `query:iter()` on other Lua versions: a structural change during
//! the loop only makes the views of later rows look their components up again.
#![allow(unsafe_code)]

use std::{
    os::raw::c_int,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};

use bevy_ecs::entity::Entity;
use bevy_mod_scripting_bindings::{InteropError, ReflectReference, ScriptQueryBuilder};
use bevy_mod_scripting_world::ThreadWorldContainer;
use bevy_platform::collections::HashMap;
use mlua::{LightUserData, Lua, ffi};

use super::native::{Ready, run, with_raw};
use super::view::view_kind;
use crate::IntoInteropError;

/// What a cell of a row holds, `kind` of [`CursorCell`].
const ABSENT: u32 = 0;
const VIEW: u32 = 1;
const REFERENCE: u32 = 2;

/// A component of a row, `bms_cursor_cell` in Lua.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CursorCell {
    address: usize,
    changed_tick: usize,
    component: u32,
    /// [`ABSENT`], [`VIEW`] or [`REFERENCE`]
    kind: u32,
}

/// The rows of a query, `bms_cursor` in Lua: read only, but for `pos`, the next row Lua makes.
#[repr(C)]
struct CursorHeader {
    len: u32,
    width: u32,
    pos: u32,
    this_run: u32,
    structural: u64,
    context: u64,
    /// `len` entities, `Entity::to_bits`, for views
    entity_bits: *const u64,
    /// the same entities, for values (their bytes)
    entities: *const Entity,
    /// `len * width` cells
    cells: *const CursorCell,
}

/// A query snapshot. Owned by [`CURSORS`] until Lua collects its cursor, the header first so Lua reads it at the
/// cursor's address.
#[repr(C)]
struct QueryCursor {
    header: CursorHeader,
    entity_bits: Vec<u64>,
    entities: Vec<Entity>,
    cells: Vec<CursorCell>,
    /// the references of [`REFERENCE`] cells, at the cell's index
    references: Vec<Option<ReflectReference>>,
}

/// Live cursors by id, as raw pointers: Lua writes `pos` through them, so no `Box` may claim them meanwhile.
struct Cursors(HashMap<u64, *mut QueryCursor>);
// Safety: cursors are only touched by the thread running the Lua state which owns them, the map only holds them
unsafe impl Send for Cursors {}

static CURSORS: Mutex<Option<Cursors>> = Mutex::new(None);

fn with_cursors<O>(f: impl FnOnce(&mut HashMap<u64, *mut QueryCursor>) -> O) -> O {
    let mut cursors = CURSORS.lock().unwrap_or_else(PoisonError::into_inner);
    f(&mut cursors.get_or_insert_with(|| Cursors(HashMap::default())).0)
}

/// The layouts view.lua checks its declarations against.
pub(crate) const CURSOR_SIZES: [usize; 2] = [size_of::<CursorHeader>(), size_of::<CursorCell>()];

/// `query_cursor(query)` for view.lua: snapshots the query and returns `(cursor, id, names)`, the cursor's address,
/// its id (for [`cursor_reference`] and [`free_cursor`]) and the C name of each column with views (false otherwise).
pub(crate) unsafe extern "C-unwind" fn query_cursor(l: *mut ffi::lua_State) -> c_int {
    unsafe {
        run(l, || {
            let query = super::reference::reference_at(l, 1)
                .ok_or_else(|| InteropError::str("expected a query"))?
                .clone();
            let world = ThreadWorldContainer::try_get_context()?.world;
            let builder: ScriptQueryBuilder = query.downcast(world.clone())?;
            // the matches, and which of their components are present: no references yet, only columns without views
            // get them, and nothing can claim access while the query borrows the world
            let width = builder.components.len();
            let (mut entities, mut present) = (Vec::new(), Vec::new());
            builder.for_each_match(&world, |entity| {
                entities.push(entity.id());
                present.extend((0..width).map(|column| builder.has_component_at(entity, column)));
            })?;
            with_raw(l, |lua, _| build_cursor(lua, &builder, entities, &present))
        })
    }
}

/// A cursor over the `entities` matching `builder`, whose components at `present[row * width + column]` are present.
fn build_cursor(
    lua: &Lua,
    builder: &ScriptQueryBuilder,
    entities: Vec<Entity>,
    present: &[bool],
) -> Result<Ready, InteropError> {
    let width = builder.components.len();
    let entity_bits = entities
        .iter()
        .map(|entity| entity.to_bits())
        .collect::<Vec<_>>();
    let mut cells = Vec::with_capacity(present.len());
    let mut references = Vec::with_capacity(present.len());
    let world = ThreadWorldContainer::try_get_context()?.world;
    // what each column's views share and its access (`None`: no views), worked out once: the cells only look up their
    // addresses
    let mut names: Vec<Option<&'static str>> = vec![None; width];
    let mut columns = Vec::with_capacity(width);
    for column in 0..width {
        let kind = match entities.first() {
            Some(entity) => view_kind(lua, &world, &builder.component_reference(*entity, column))?,
            None => None,
        };
        columns.push(kind.and_then(|kind| {
            let access = world.view_column(kind.component, true).ok().flatten()?;
            Some((kind, access))
        }));
    }
    let mut epochs = None;
    for (row, entity) in entities.iter().enumerate() {
        for column in 0..width {
            if !present[row * width + column] {
                cells.push(CursorCell {
                    kind: ABSENT,
                    ..Default::default()
                });
                references.push(None);
                continue;
            }
            let view = match &columns[column] {
                // Safety: as in `prepare_view`, the access is the column's component's
                Some((kind, access)) => match unsafe { world.view_target_in(access, *entity) } {
                    Ok(Some(target)) => Some(kind.view(entity.to_bits(), target)),
                    _ => None,
                },
                None => None,
            };
            match view {
                Some(view) => {
                    names[column] = Some(view.c_name);
                    epochs.get_or_insert((
                        view.header.structural,
                        view.header.context,
                        view.header.this_run,
                    ));
                    cells.push(CursorCell {
                        address: view.header.address,
                        changed_tick: view.header.changed_tick,
                        component: view.header.component,
                        kind: VIEW,
                    });
                    references.push(None);
                }
                None => {
                    cells.push(CursorCell {
                        kind: REFERENCE,
                        ..Default::default()
                    });
                    references.push(Some(builder.component_reference(*entity, column)));
                }
            }
        }
    }
    // no view: their epochs are never read
    let (structural, context, this_run) = epochs.unwrap_or_default();
    let len = u32::try_from(entities.len())
        .map_err(|_| InteropError::str("too many query results for a cursor"))?;
    let cursor = Box::into_raw(Box::new(QueryCursor {
        header: CursorHeader {
            len,
            width: width as u32,
            pos: 0,
            this_run,
            structural,
            context,
            entity_bits: std::ptr::null(),
            entities: std::ptr::null(),
            cells: std::ptr::null(),
        },
        entity_bits,
        entities,
        cells,
        references,
    }));
    // Safety: just made, owned by `CURSORS` from here: the vectors never change, so their buffers stay put
    unsafe {
        (*cursor).header.entity_bits = (*cursor).entity_bits.as_ptr();
        (*cursor).header.entities = (*cursor).entities.as_ptr();
        (*cursor).header.cells = (*cursor).cells.as_ptr();
    }
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    with_cursors(|cursors| cursors.insert(id, cursor));

    let names = lua
        .create_table_with_capacity(width, 0)
        .and_then(|table| {
            for (column, name) in names.into_iter().enumerate() {
                match name {
                    Some(name) => table.raw_set(column + 1, name)?,
                    None => table.raw_set(column + 1, false)?,
                }
            }
            Ok(table)
        })
        .map_err(IntoInteropError::to_bms_error)?;
    Ok(Ready::Many(vec![
        Ready::Value(mlua::Value::LightUserData(LightUserData(cursor.cast()))),
        Ready::Number(id as f64),
        Ready::Value(mlua::Value::Table(names)),
    ]))
}

/// `cursor_reference(id, cell)` for view.lua: the reference of a [`REFERENCE`] cell (0-based), nil otherwise.
pub(crate) unsafe extern "C-unwind" fn cursor_reference(l: *mut ffi::lua_State) -> c_int {
    unsafe {
        run(l, || {
            let id = ffi::lua_tonumber(l, 1) as u64;
            let cell = ffi::lua_tonumber(l, 2) as usize;
            let reference = with_cursors(|cursors| {
                let cursor = *cursors
                    .get(&id)
                    .ok_or_else(|| InteropError::str("the query cursor is gone"))?;
                // Safety: alive while it's in the map; `references` isn't written after the cursor was made (Lua only
                // writes `header.pos`, another field)
                let references: &Vec<Option<ReflectReference>> = &(*cursor).references;
                Ok::<_, InteropError>(references.get(cell).cloned().flatten())
            })?;
            // the cursor found its column has no overlay: a reference, not a view
            match reference {
                Some(reference) => super::reference::prepare_reference(l, reference),
                None => Ok(Ready::Nothing),
            }
        })
    }
}

/// `free_cursor(id)` for view.lua, when Lua collects the cursor.
pub(crate) unsafe extern "C-unwind" fn free_cursor(l: *mut ffi::lua_State) -> c_int {
    unsafe {
        let id = ffi::lua_tonumber(l, 1) as u64;
        if let Some(cursor) = with_cursors(|cursors| cursors.remove(&id)) {
            // Safety: made by `Box::into_raw`, removed from the map once; Lua no longer holds its address (its cdata
            // was collected). A panicking drop must not unwind through the collector
            let cursor = std::panic::AssertUnwindSafe(cursor);
            let _ = std::panic::catch_unwind(move || drop(Box::from_raw({ cursor }.0)));
        }
    }
    0
}
