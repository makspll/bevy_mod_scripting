//! Interning names into [`Symbol`]s.

use std::borrow::Cow;

use bevy_platform::collections::HashMap;

use crate::Symbol;

/// Maps names to [`Symbol`]s and back. A name keeps its symbol for the interner's lifetime.
///
/// Names are `Cow<'static, str>` like the function registry's: static names (from `TypeInfo` and codegen, nearly all
/// of them) are never copied, names made at runtime (script registrations) are owned.
#[derive(Default, Debug)]
pub struct SymbolInterner {
    symbol_by_name: HashMap<Cow<'static, str>, Symbol>,
    name_by_symbol: Vec<Cow<'static, str>>,
}

impl SymbolInterner {
    /// The symbol of `name`, interning it if it is new.
    pub fn intern(&mut self, name: impl Into<Cow<'static, str>>) -> Symbol {
        let name = name.into();
        if let Some(symbol) = self.symbol_by_name.get(&*name) {
            return *symbol;
        }
        let symbol = Symbol(self.name_by_symbol.len() as u32);
        // an owned name is stored twice, which only names made at runtime are
        self.name_by_symbol.push(name.clone());
        self.symbol_by_name.insert(name, symbol);
        symbol
    }

    /// The symbol of `name` if it was interned. Lookups use this: a name never interned is no member of any type.
    pub fn symbol_of(&self, name: &str) -> Option<Symbol> {
        self.symbol_by_name.get(name).copied()
    }

    /// The name `symbol` was interned from.
    pub fn name_of(&self, symbol: Symbol) -> Option<&str> {
        self.name_by_symbol
            .get(symbol.0 as usize)
            .map(|name| &**name)
    }
}
