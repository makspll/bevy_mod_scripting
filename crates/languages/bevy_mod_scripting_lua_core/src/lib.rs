//! The Lua side of bevy_mod_scripting, for every Lua version mlua supports: script values ([`script_value`]),
//! references to reflected values ([`reference`]) and typed calls of registered functions ([`native`]), written against the
//! Lua C API where speed matters.
//!
//! `bevy_mod_scripting_lua` builds contexts, loads scripts and runs callbacks on top of it.
use std::ops::Deref;

use bevy_asset::AssetPath;
use bevy_mod_scripting_bindings::InteropError;

/// LuaJIT query cursors
#[cfg(any(feature = "luajit", feature = "luajit52"))]
mod cursor;
/// Typed calls of registered functions
pub mod native;
/// References to reflected values, and types
pub mod reference;
/// Script values in Lua
pub mod script_value;
/// LuaJIT views of components
#[cfg(any(feature = "luajit", feature = "luajit52"))]
mod view;

#[cfg(any(feature = "luajit", feature = "luajit52"))]
pub use bevy_mod_scripting_ffi::{ReflectFfiField, register_overlay_type_data};

/// Prepares a new Lua state for BMS values: the metatables of references and types, and their caches (see
/// [`reference`]), and on LuaJIT views of components. Call once, before pushing any reference or type.
pub fn install(lua: &mlua::Lua) -> mlua::Result<()> {
    reference::install(lua)?;
    #[cfg(any(feature = "luajit", feature = "luajit52"))]
    view::install(lua)?;
    Ok(())
}

/// Runs `f`, Rust entering `lua`'s script code (a callback, a script's body, a Lua function called from Rust). On
/// LuaJIT, the addresses views of components cache are only used within the script code they were made in: Rust code
/// may change the world in between, without the claims which mark structural changes.
pub fn enter_script<R>(lua: &mlua::Lua, f: impl FnOnce() -> R) -> R {
    #[cfg(any(feature = "luajit", feature = "luajit52"))]
    let _restore = view::enter(lua);
    #[cfg(not(any(feature = "luajit", feature = "luajit52")))]
    let _ = lua;
    f()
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
