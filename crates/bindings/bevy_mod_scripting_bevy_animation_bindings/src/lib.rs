//! Script bindings for bevy animation playback.

use bevy_app::{App, Plugin};

mod animation_graph;
mod animation_node_index;
mod animation_player;

/// Registers the animation script bindings.
#[derive(Default)]
pub struct BevyAnimationBindingsPlugin;

impl Plugin for BevyAnimationBindingsPlugin {
    fn finish(&self, app: &mut App) {
        let registry = app
            .world()
            .resource::<bevy_ecs::reflect::AppTypeRegistry>()
            .clone();
        bevy_mod_scripting_bindings::set_crate_script_namespaces(
            &mut registry.write(),
            &["bevy_animation"],
            "animation",
        );
    }

    fn build(&self, app: &mut App) {
        // `AnimationGraph::add_clip` takes a handle of it, bevy registers both only with its `AnimationPlugin`
        app.register_type::<bevy_animation::AnimationClip>()
            .register_type::<bevy_asset::Handle<bevy_animation::AnimationClip>>();
        let world = app.world_mut();
        animation_player::register(world);
        animation_node_index::register(world);
        animation_graph::register(world);
    }
}
