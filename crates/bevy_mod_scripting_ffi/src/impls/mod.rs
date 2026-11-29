//! Overlays over types from specific crates, one module per crate.

#[cfg(feature = "bevy_color")]
mod bevy_color;
mod bevy_ecs;
#[cfg(feature = "bevy_math")]
mod bevy_math;
#[cfg(feature = "bevy_shape")]
mod bevy_shape;
#[cfg(feature = "bevy_transform")]
mod bevy_transform;
mod core;
mod glam;
