//! Module managing script registered callbacks
use std::{marker::PhantomData, sync::Arc};

use bevy_app::Plugin;
use bevy_ecs::{resource::Resource, world::WorldId};
use bevy_mod_scripting_bindings::{Args, InteropError, Sink};
use bevy_mod_scripting_script::ScriptAttachment;
use bevy_platform::collections::HashMap;
use parking_lot::RwLock;

use crate::IntoScriptPluginParams;

/// A callback function encapsulating the callback context, called with the arguments, the script's context, the world and the
/// sink its result is written into, as [`HandlerFn`](crate::handler::HandlerFn)
pub type CallbackFn<P> = dyn Fn(
        &dyn Args,
        &mut <P as IntoScriptPluginParams>::C,
        WorldId,
        &mut dyn Sink,
    ) -> Result<(), InteropError>
    + Send
    + Sync
    + 'static;

/// A resource containing the callbacks for this script plugin.
///
/// Scripts can opt to register callbacks which are then used to invoke event callbacks.
#[derive(Resource)]
pub struct ScriptCallbacks<P: IntoScriptPluginParams> {
    /// The callbacks registered per script
    pub callbacks: Arc<RwLock<HashMap<(ScriptAttachment, String), Arc<CallbackFn<P>>>>>,
}

impl<P: IntoScriptPluginParams> ScriptCallbacks<P> {
    /// Removes the callbacks the script registered.
    pub fn remove(&self, attachment: &ScriptAttachment) {
        self.callbacks
            .write()
            .retain(|(registered_by, _), _| registered_by != attachment);
    }
}

/// A `(ScriptAttachment, String)` key borrowing its parts, so lookups don't allocate. Hashes the same as the key.
#[derive(Hash)]
pub(crate) struct CallbackKeyRef<'a>(pub &'a ScriptAttachment, pub &'a str);

impl equivalent::Equivalent<(ScriptAttachment, String)> for CallbackKeyRef<'_> {
    fn equivalent(&self, key: &(ScriptAttachment, String)) -> bool {
        self.1 == key.1 && *self.0 == key.0
    }
}

impl<P: IntoScriptPluginParams> Clone for ScriptCallbacks<P> {
    fn clone(&self) -> Self {
        Self {
            callbacks: self.callbacks.clone(),
        }
    }
}

impl<P: IntoScriptPluginParams> Default for ScriptCallbacks<P> {
    fn default() -> Self {
        Self {
            callbacks: Default::default(),
        }
    }
}

/// Plugin adding necessary resources to handle callback storage for script plugins.
pub struct ScriptCallbacksPlugin<P: IntoScriptPluginParams> {
    _ph: PhantomData<fn(P)>,
}

impl<P: IntoScriptPluginParams> Default for ScriptCallbacksPlugin<P> {
    fn default() -> Self {
        Self {
            _ph: Default::default(),
        }
    }
}

impl<P: IntoScriptPluginParams> Plugin for ScriptCallbacksPlugin<P> {
    fn build(&self, app: &mut bevy_app::App) {
        app.init_resource::<ScriptCallbacks<P>>();
    }
}
