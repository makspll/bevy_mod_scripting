//! Every overlay of this crate, type erased, so runtime code (e.g. `bevy_mod_scripting_schema`) can find them by
//! `TypeId`.

use core::any::TypeId;

use crate::{
    CDecl, FfiField,
    layout::{OverlayLayout, VariantBytes},
};

/// What an overlaid type's [`FfiField`] impl says, type erased.
#[derive(Clone, Copy)]
pub struct OverlayEntry {
    /// The real type
    pub type_id: TypeId,
    /// The real type's name, for errors
    pub type_name: &'static str,
    /// `size_of` the real type
    pub size_of_type: usize,
    /// `align_of` the real type
    pub align_of_type: usize,
    /// [`FfiField::LAYOUT`]
    pub layout: &'static OverlayLayout<'static>,
    /// [`FfiField::VARIANTS`]
    pub variants: &'static [VariantBytes],
    /// [`FfiField::C_DECL`]
    pub c_decl: CDecl,
}

impl OverlayEntry {
    /// The entry of `T`
    pub fn of<T: FfiField + 'static>() -> Self {
        Self {
            type_id: TypeId::of::<T>(),
            type_name: core::any::type_name::<T>(),
            size_of_type: size_of::<T>(),
            align_of_type: align_of::<T>(),
            layout: T::LAYOUT,
            variants: T::VARIANTS,
            c_decl: T::C_DECL,
        }
    }
}

/// Every overlay of this crate with the enabled features, scalars aside. Overlays added to the crate must be listed
/// here: the C tests generate their header from this list, so a missing overlay goes unchecked by the C compiler too.
pub fn overlays() -> Vec<OverlayEntry> {
    macro_rules! entries {
        ($($ty:ty),* $(,)?) => { [$(OverlayEntry::of::<$ty>()),*] };
    }
    use glam::*;
    let mut overlays = Vec::new();
    overlays.extend(entries![
        Vec2,
        Vec3,
        Vec3A,
        Vec4,
        Quat,
        Mat2,
        Mat3,
        Mat3A,
        Mat4,
        Affine2,
        Affine3A, //
        DVec2,
        DVec3,
        DVec4,
        DQuat,
        DMat2,
        DMat3,
        DMat4,
        DAffine2,
        DAffine3, //
        I8Vec2,
        I8Vec3,
        I8Vec4,
        U8Vec2,
        U8Vec3,
        U8Vec4,
        I16Vec2,
        I16Vec3,
        I16Vec4,
        U16Vec2,
        U16Vec3,
        U16Vec4, //
        IVec2,
        IVec3,
        IVec4,
        UVec2,
        UVec3,
        UVec4,
        I64Vec2,
        I64Vec3,
        I64Vec4,
        U64Vec2,
        U64Vec3,
        U64Vec4, //
        USizeVec2,
        USizeVec3,
        USizeVec4,
        ISizeVec2,
        ISizeVec3,
        ISizeVec4, //
        BVec2,
        BVec3,
        BVec4,
        EulerRot, //
        Option<u8>,
        Option<u16>,
        Option<u32>,
        Option<u64>,
        Option<i8>,
        Option<i16>,
        Option<i32>,
        Option<i64>,
        Option<usize>,
        Option<isize>,
        Option<f32>,
        Option<f64>, //
        Option<Vec2>,
        Option<Vec3>,
        Option<Vec4>,
        Option<Quat>,
        Option<DVec2>,
        Option<DVec3>,
        Option<DVec4>,
        Option<IVec2>,
        Option<IVec3>,
        Option<IVec4>,
        Option<UVec2>,
        Option<UVec3>,
        Option<UVec4>, //
        Option<core::num::NonZeroU8>,
        Option<core::num::NonZeroU16>,
        Option<core::num::NonZeroU32>,
        Option<core::num::NonZeroU64>,
        Option<core::num::NonZeroI8>,
        Option<core::num::NonZeroI16>,
        Option<core::num::NonZeroI32>,
        Option<core::num::NonZeroI64>,
        Option<core::num::NonZeroUsize>,
        Option<core::num::NonZeroIsize>,
        bevy_ecs::entity::Entity,
        Option<bevy_ecs::entity::Entity>,
    ]);
    #[cfg(feature = "bevy_math")]
    overlays.extend(entries![
        bevy_math::Rect,
        bevy_math::IRect,
        bevy_math::URect,
        bevy_math::Dir2,
        bevy_math::Dir3,
        bevy_math::Dir3A,
        bevy_math::Rot2,
        bevy_math::Isometry2d,
        bevy_math::Isometry3d,
    ]);
    #[cfg(feature = "bevy_shape")]
    overlays.extend(entries![
        bevy_shape::Circle,
        bevy_shape::Sphere,
        bevy_shape::Ray2d,
        bevy_shape::Ray3d,
        bevy_shape::Aabb2d,
        bevy_shape::Aabb3d,
        bevy_shape::BoundingCircle,
        bevy_shape::BoundingSphere,
    ]);
    #[cfg(feature = "bevy_transform")]
    overlays.extend(entries![
        bevy_transform::components::Transform,
        bevy_transform::components::GlobalTransform,
    ]);
    #[cfg(feature = "bevy_color")]
    overlays.extend(entries![
        bevy_color::Srgba,
        bevy_color::LinearRgba,
        bevy_color::Hsla,
        bevy_color::Hsva,
        bevy_color::Hwba,
        bevy_color::Laba,
        bevy_color::Lcha,
        bevy_color::Oklaba,
        bevy_color::Oklcha,
        bevy_color::Xyza,
        bevy_color::Okhsla,
        bevy_color::Okhsva,
        bevy_color::Okhwba,
        bevy_color::Color,
    ]);
    overlays
}
