//! The Lua side of bevy_mod_scripting, for every Lua version mlua supports: script values ([`script_value`]),
//! references to reflected values ([`reference`]) and typed calls of registered functions ([`native`]), written against the
//! Lua C API where speed matters.
//!
//! `bevy_mod_scripting_lua` builds contexts, loads scripts and runs callbacks on top of it.
use std::ops::Deref;

use bevy_asset::AssetPath;
use bevy_mod_scripting_bindings::InteropError;

/// Typed calls of registered functions
pub mod native;
/// References to reflected values, and types
pub mod reference;
/// Script values in Lua
pub mod script_value;

/// Prepares a new Lua state for BMS values: the caches of functions (see [`reference`]). Call once, before running scripts.
pub fn install(lua: &mlua::Lua) -> mlua::Result<()> {
    lua.set_app_data(script_value::LuaFunctionCache::default());
    reference::install(lua)
}

/// App data which can be retrieved via [`mlua::Lua::app_data_ref`], containing some metadata about scripts present
#[derive(Default, Debug)]
pub struct LuaContextAppData {
    /// the asset path of the script loaded last if this is a shared context, or the only script if it's not.
    pub last_loaded_script_name: Option<AssetPath<'static>>,
}

/// A trait to convert between mlua::Error and InteropError
pub trait IntoInteropError {
    /// Convert into InteropError
    fn to_bms_error(self) -> InteropError;
}

impl IntoInteropError for mlua::Error {
    fn to_bms_error(self) -> InteropError {
        match self {
            mlua::Error::CallbackError { traceback, cause }
                if matches!(cause.as_ref(), mlua::Error::ExternalError(_)) =>
            {
                let inner = cause.deref().clone();
                inner.to_bms_error().with_context(traceback)
            }
            e => {
                if let Some(inner) = e.downcast_ref::<InteropError>() {
                    inner.clone()
                } else {
                    InteropError::external(e)
                }
            }
        }
    }
}

/// A trait to convert between InteropError and mlua::Error
pub trait IntoMluaError {
    /// Convert into mlua::Error
    fn to_lua_error(self) -> mlua::Error;
}

impl<T: Into<InteropError>> IntoMluaError for T {
    fn to_lua_error(self) -> mlua::Error {
        let error: InteropError = self.into();
        mlua::Error::external(error)
    }
}
