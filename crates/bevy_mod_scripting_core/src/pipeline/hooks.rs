use bevy_ecs::{
    system::{Commands, In},
    world::{World, WorldId},
};
use bevy_mod_scripting_bindings::remove_script_registrations;
use bevy_mod_scripting_script::ScriptAttachment;

use crate::{
    commands::RunScriptCallback,
    event::{IntoCallbackLabel, OnScriptLoaded, OnScriptReloaded, OnScriptUnloaded},
    script_system::remove_script_systems,
};

use super::*;

pub(crate) fn clear_machine_data(
    attachment: In<ScriptAttachment>,
    mut datas: ResMut<ActiveMachinesData>,
) {
    datas.0.remove(&attachment.0);
}

/// Scripts whose reload or unload failed keep their context, scripts which never loaded can be loaded again.
pub(crate) fn process_machine_failure<P: IntoScriptPluginParams>(
    attachment: In<ScriptAttachment>,
    script_contexts: ResMut<ScriptContexts<P>>,
    mut commands: Commands,
) {
    let mut script_contexts = script_contexts.write();

    if script_contexts
        .mark_active_if_not_loading(&attachment)
        .is_err()
    {
        script_contexts.replace_context(&attachment, crate::script::Context::LoadFailed);
        // what the script registered before it failed
        let attachment = attachment.0;
        commands.queue(move |world: &mut World| {
            remove_registrations(world, &attachment);
            remove_callbacks::<P>(world, &attachment);
        });
    }
}

/// Queues the `on_script_loaded` callback for a script whose context was just assigned.
pub(crate) fn queue_on_script_loaded<P: IntoScriptPluginParams>(
    event: &ContextAssigned<P>,
    commands: &mut Commands,
    world_id: WorldId,
) {
    let emit_responses = P::readonly_configuration(world_id).emit_responses;
    bevy_log::debug!(
        "Running on_script_loaded hook for script: {}",
        event.attachment
    );
    commands.queue(
        RunScriptCallback::<P>::new(
            event.attachment.clone(),
            OnScriptLoaded::into_callback_label(),
            vec![],
            emit_responses,
        )
        .with_context_override(event.context.clone()),
    );
}

/// Queues the `on_script_unloaded` callback for a script which is unloaded or reloaded, what it returns is kept for
/// `on_script_reloaded`.
pub(crate) fn queue_on_script_unloaded<P: IntoScriptPluginParams>(
    attachment: &ScriptAttachment,
    existing_context: &Arc<Mutex<P::C>>,
    commands: &mut Commands,
    world_id: WorldId,
) {
    let emit_responses = P::readonly_configuration(world_id).emit_responses;
    bevy_log::debug!("Running on_script_unloaded hook for script: {attachment}");
    commands.queue(
        RunScriptCallback::<P>::new(
            attachment.clone(),
            OnScriptUnloaded::into_callback_label(),
            vec![],
            emit_responses,
        )
        .with_context_override(existing_context.clone())
        .with_post_callback_handler(|world, attachment, response| {
            if let Ok(v) = response.as_ref() {
                bevy_log::debug!(
                    "on_script_unloaded hook for script: {attachment} setting reload_state: {v:?}"
                );
                let mut datas = world.get_resource_or_init::<ActiveMachinesData>();
                datas.0.entry(attachment).or_default().reload_state = v.clone();
            }
        }),
    );
}

/// Removes the registrations and script systems of a script.
pub(crate) fn remove_registrations(world: &mut World, attachment: &ScriptAttachment) {
    remove_script_registrations(world, attachment);
    remove_script_systems(world, attachment);
}

/// Removes the callbacks a script registered.
pub(crate) fn remove_callbacks<P: IntoScriptPluginParams>(
    world: &mut World,
    attachment: &ScriptAttachment,
) {
    world
        .get_resource_or_init::<ScriptCallbacks<P>>()
        .remove(attachment);
}

/// Queues the `on_script_reloaded` callback, if the script's context was just re-assigned after a reload.
pub(crate) fn queue_on_script_reloaded<P: IntoScriptPluginParams>(
    event: &ContextAssigned<P>,
    commands: &mut Commands,
    world_id: WorldId,
    datas: &ActiveMachinesData,
) {
    let emit_responses = P::readonly_configuration(world_id).emit_responses;

    if event.is_new_context {
        return;
    }

    let unload_state = datas
        .0
        .get(&event.attachment)
        .map(|e| e.reload_state.clone())
        .unwrap_or_default();

    bevy_log::debug!(
        "Running on_script_reloaded hook for script: {}, with unload_state: {:?}, with data count: {}",
        event.attachment,
        unload_state,
        datas.0.len()
    );

    commands.queue(
        RunScriptCallback::<P>::new(
            event.attachment.clone(),
            OnScriptReloaded::into_callback_label(),
            vec![unload_state],
            emit_responses,
        )
        .with_context_override(event.context.clone()),
    )
}
