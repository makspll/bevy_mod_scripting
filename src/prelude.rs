pub use bevy_mod_scripting_core::{
    ConfigureScriptPlugin, IntoScriptPluginParams, callback_labels,
    event::ScriptCallbackMessage,
    handler::event_handler,
    script::{ScriptComponent, ScriptId},
};

pub use bevy_mod_scripting_bindings::{
    CoreScriptGlobalsPlugin, NamespaceMembers, ScriptValue, function::namespace::NamespaceBuilder,
};

pub use bevy_mod_scripting_functions::ConstructorsPlugin;

pub use bevy_mod_scripting_script::*;

pub use bevy_mod_scripting_asset::*;

pub use bevy_mod_scripting_core::commands::*;

// out until the language glue is ported to the call protocol
// #[cfg(feature = "lua")]
// pub use bevy_mod_scripting_lua::LuaScriptingPlugin;
// #[cfg(feature = "rune")]
// pub use bevy_mod_scripting_rune::RuneScriptingPlugin;

pub use crate::{BMSPlugin, ScriptFunctionsPlugin};

pub use bevy_mod_scripting_derive::*;
