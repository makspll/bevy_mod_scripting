//! The store of all type tables.

use std::{
    any::TypeId,
    borrow::Cow,
    sync::atomic::{AtomicU32, Ordering},
};

use bevy_platform::collections::HashMap;

use crate::{
    FunctionId, Member, MemberKey, SymbolInterner, TypeIndex, TypeTable, type_table::MemberSlots,
};

/// Every [`TypeTable`], indexed by [`TypeIndex`], and the [`SymbolInterner`] their names come from.
///
/// Append-only: a table never changes once final, so what was resolved against it (a [`Place`](crate::Place)) stays
/// valid. A new version of a type (a script type declared again) is a new table, at a new index.
///
/// Open decision: how the hot path reaches it (a lock-free snapshot swapped on registration, a `RwLock` like the
/// `TypeRegistry`, or owned by the world and passed in with each call).
#[derive(Debug)]
pub struct Schema {
    id: SchemaId,
    type_tables: Vec<TypeTable>,
    /// Tables from this index on are still being built (by a [source](crate::sources), then methods added), until
    /// [`Schema::finalize_tables`]
    final_table_count: usize,
    type_index_by_type_id: HashMap<TypeId, TypeIndex>,
    symbols: SymbolInterner,
}

/// Which [`Schema`] something was resolved against: unique per schema in the process, so a [`Place`](crate::Place)
/// is never walked with another schema's tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SchemaId(u32);

impl SchemaId {
    /// Given to every schema once the ids ran out, rather than reusing one; never [`SchemaId::matches`]
    const EXHAUSTED: Self = Self(u32::MAX);

    /// Whether this and `other` are the same schema's id.
    #[inline]
    pub fn matches(self, other: SchemaId) -> bool {
        self == other && self != Self::EXHAUSTED
    }
}

impl Default for Schema {
    fn default() -> Self {
        /// The next id, stopping at [`SchemaId::EXHAUSTED`] instead of wrapping around
        static NEXT_ID: AtomicU32 = AtomicU32::new(0);
        let id = NEXT_ID
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| {
                (id != SchemaId::EXHAUSTED.0).then(|| id + 1)
            })
            .unwrap_or(SchemaId::EXHAUSTED.0);
        Self {
            id: SchemaId(id),
            type_tables: Vec::new(),
            final_table_count: 0,
            type_index_by_type_id: HashMap::default(),
            symbols: SymbolInterner::default(),
        }
    }
}

/// Why a table can't be added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchemaError {
    /// The Rust type has a table already, at this index: tables never change once added
    TypeHasTable(TypeIndex),
}

impl core::fmt::Display for SchemaError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::TypeHasTable(type_index) => {
                write!(f, "the type has a table already, at {type_index:?}")
            }
        }
    }
}

impl core::error::Error for SchemaError {}

impl Schema {
    /// This schema's id
    #[inline]
    pub fn id(&self) -> SchemaId {
        self.id
    }

    /// The table of `type_index`
    #[inline]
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

    /// The index the next table will get, for sources building tables which refer to themselves
    pub fn next_type_index(&self) -> TypeIndex {
        TypeIndex(self.type_tables.len() as u32)
    }

    /// Adds `type_table`, final. Returns its index, which [`TypeTable::type_index`] is set to.
    pub fn insert_type_table(&mut self, type_table: TypeTable) -> Result<TypeIndex, SchemaError> {
        let type_index = self.insert_pending_table(type_table)?;
        self.finalize_tables();
        Ok(type_index)
    }

    /// Adds `type_table`, editable through [`Schema::pending_table_mut`] until [`Schema::finalize_tables`].
    pub(crate) fn insert_pending_table(
        &mut self,
        mut type_table: TypeTable,
    ) -> Result<TypeIndex, SchemaError> {
        let type_id = type_table.type_id();
        if let Some(existing) = type_id.and_then(|type_id| self.type_index_of(type_id)) {
            return Err(SchemaError::TypeHasTable(existing));
        }
        let type_index = self.next_type_index();
        type_table.type_index = type_index;
        if let Some(type_id) = type_id {
            self.type_index_by_type_id.insert(type_id, type_index);
        }
        self.type_tables.push(type_table);
        Ok(type_index)
    }

    /// The table of `type_index` is final: it never changes again.
    pub(crate) fn is_final(&self, type_index: TypeIndex) -> bool {
        (type_index.0 as usize) < self.final_table_count
    }

    /// The table of `type_index` if it isn't final yet: added by the running source.
    pub(crate) fn pending_table_mut(&mut self, type_index: TypeIndex) -> Option<&mut TypeTable> {
        if self.is_final(type_index) {
            return None;
        }
        self.type_tables.get_mut(type_index.0 as usize)
    }

    /// Adds `function` to the pending table of `type_index` as the [`Member::Method`] `name`, in place of a field or
    /// variant of that name: scripts reach both through one key (`v.length`, `v:length()`), methods win. `false` if
    /// the table is final or missing.
    pub fn insert_method(
        &mut self,
        type_index: TypeIndex,
        name: impl Into<Cow<'static, str>>,
        function: FunctionId,
    ) -> bool {
        let key = MemberKey::Name(self.symbols.intern(name));
        let Some(type_table) = self.pending_table_mut(type_index) else {
            return false;
        };
        let mut members = std::mem::take(&mut type_table.members).into_vec();
        match members.binary_search_by_key(&key, |(member_key, _)| *member_key) {
            Ok(position) => members[position].1 = Member::Method(function),
            Err(position) => members.insert(position, (key, Member::Method(function))),
        }
        type_table.members = members.into();
        true
    }

    /// Adds `member` under `key` to the pending table of `type_index`, unless the key is taken: a type's own members
    /// keep their keys. `false` if taken, or if the table is final or missing.
    pub fn insert_vacant(&mut self, type_index: TypeIndex, key: MemberKey, member: Member) -> bool {
        let Some(type_table) = self.pending_table_mut(type_index) else {
            return false;
        };
        let Err(position) = type_table
            .members
            .binary_search_by_key(&key, |(member_key, _)| *member_key)
        else {
            return false;
        };
        let mut members = std::mem::take(&mut type_table.members).into_vec();
        members.insert(position, (key, member));
        type_table.members = members.into();
        true
    }

    /// Every table, by index.
    pub fn type_tables(&self) -> &[TypeTable] {
        &self.type_tables
    }

    /// Makes every pending table final, building its member lookup. Sources leave their tables pending so methods
    /// can be added ([`Schema::insert_method`]); lookups in pending tables search instead of hashing.
    pub fn finalize_tables(&mut self) {
        for type_table in &mut self.type_tables[self.final_table_count..] {
            type_table.member_slots =
                MemberSlots::new(type_table.members.iter().map(|(member_key, _)| *member_key));
        }
        self.final_table_count = self.type_tables.len();
    }
}
