//! The store of all type tables.

use std::any::TypeId;

use bevy_platform::collections::HashMap;

use crate::{SymbolInterner, TypeIndex, TypeTable};

/// Every [`TypeTable`], indexed by [`TypeIndex`], and the [`SymbolInterner`] their names come from.
///
/// Open decision: how the hot path reaches it (a lock-free snapshot swapped on registration, a `RwLock` like the
/// `TypeRegistry`, or owned by the world and passed in with each call).
#[derive(Default, Debug)]
pub struct Schema {
    type_tables: Vec<TypeTable>,
    type_index_by_type_id: HashMap<TypeId, TypeIndex>,
    symbols: SymbolInterner,
    /// Bumped whenever a table changes, so what was resolved against an older schema can tell
    generation: u64,
}

impl Schema {
    /// The table of `type_index`
    pub fn type_table(&self, type_index: TypeIndex) -> Option<&TypeTable> {
        self.type_tables.get(type_index.0 as usize)
    }

    /// The index of the Rust type `type_id`, if it has a table
    pub fn type_index_of(&self, type_id: TypeId) -> Option<TypeIndex> {
        self.type_index_by_type_id.get(&type_id).copied()
    }

    /// The names the tables' symbols come from
    pub fn symbols(&self) -> &SymbolInterner {
        &self.symbols
    }

    /// The names, to intern new ones
    pub fn symbols_mut(&mut self) -> &mut SymbolInterner {
        &mut self.symbols
    }

    /// Changes whenever a table is added or replaced
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The index the next table will get, for sources building tables which refer to themselves
    pub fn next_type_index(&self) -> TypeIndex {
        TypeIndex(self.type_tables.len() as u32)
    }

    /// Adds `type_table`, or replaces the table of its Rust type. Returns its index, which
    /// [`TypeTable::type_index`] is set to.
    pub fn insert_type_table(&mut self, mut type_table: TypeTable) -> TypeIndex {
        self.generation += 1;
        let existing = type_table
            .type_id
            .and_then(|type_id| self.type_index_by_type_id.get(&type_id).copied());
        match existing {
            Some(type_index) => {
                type_table.type_index = type_index;
                self.type_tables[type_index.0 as usize] = type_table;
                type_index
            }
            None => {
                let type_index = self.next_type_index();
                type_table.type_index = type_index;
                if let Some(type_id) = type_table.type_id {
                    self.type_index_by_type_id.insert(type_id, type_index);
                }
                self.type_tables.push(type_table);
                type_index
            }
        }
    }
}
