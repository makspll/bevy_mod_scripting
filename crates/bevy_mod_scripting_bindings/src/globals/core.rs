//! The plugin setting up the namespaces scripts import

use bevy_app::{App, Plugin};
use bevy_reflect::TypeRegistration;

use super::{AppScriptNamespaceMembers, ScriptTypeFilter};

/// The namespace of the world's functions, i.e. `import_namespace("bms.world").spawn()`
pub const WORLD_NAMESPACE: &str = "bms.world";

/// A plugin setting up the namespaces scripts import, i.e. `import_namespace("math").Vec3`.
///
/// There are no globals besides the builtins: types, and functions or values registered into namespaces, are reached by importing their namespace,
/// which avoids types with the same name shadowing each other.
pub struct CoreScriptGlobalsPlugin {
    /// The filter function used to determine which types scripts can look up by name.
    /// When `true` for the given type registration, the type is part of the script type catalogue.
    pub filter: fn(&TypeRegistration) -> bool,
}

impl Default for CoreScriptGlobalsPlugin {
    fn default() -> Self {
        Self { filter: |_| true }
    }
}

impl Plugin for CoreScriptGlobalsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<AppScriptNamespaceMembers>();
        for builtin in crate::builtins::builtins() {
            if let Err(error) = crate::ScriptSchema::register_function(app.world_mut(), builtin) {
                bevy_log::error!("could not register a builtin: {error}");
            }
        }
        app.insert_resource(ScriptTypeFilter(self.filter));
    }
}
