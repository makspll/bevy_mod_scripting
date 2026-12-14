//! Every overlay of this crate, type erased, so runtime code (e.g. `bevy_mod_scripting_schema`) can find them by
//! `TypeId` or through [`ReflectOverlayLayout`] type data.

use core::any::TypeId;

use bevy_reflect::{CreateTypeData, TypeRegistry};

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

/// Type data: the type's overlay, for finding it from a [`TypeRegistry`] (see [`register_overlays`]).
#[derive(Clone, Copy)]
pub struct ReflectOverlayLayout(pub OverlayEntry);

impl<T: FfiField + 'static> CreateTypeData<T> for ReflectOverlayLayout {
    fn create_type_data(_: ()) -> Self {
        Self(OverlayEntry::of::<T>())
    }
}

/// Every overlay of this crate with the enabled features, scalars aside. Overlays added to the crate must be listed
/// in `for_each_overlay!`: the C tests generate their header from this list, so a missing overlay goes unchecked by
/// the C compiler too.
pub fn overlays() -> Vec<OverlayEntry> {
    let mut overlays = Vec::new();
    macro_rules! push {
        ($ty:ty, $reflected:ident) => {
            overlays.push(OverlayEntry::of::<$ty>())
        };
    }
    for_each_overlay!(push);
    overlays
}

/// Registers every overlaid type bevy_reflect can reflect, with its [`ReflectOverlayLayout`].
pub fn register_overlays(registry: &mut TypeRegistry) {
    macro_rules! register {
        ($ty:ty,reflected) => {{
            registry.register::<$ty>();
            registry.register_type_data::<$ty, ReflectOverlayLayout>();
        }};
        ($ty:ty,not_reflected) => {};
    }
    for_each_overlay!(register);
}

/// Calls `$each!(Type, reflected)`, or `$each!(Type, not_reflected)` for types bevy_reflect doesn't reflect, for every
/// overlay with the enabled features. The one list of them.
macro_rules! for_each_overlay {
    ($each:ident) => {{
        use core::num::*;
        use glam::*;
        for_each_overlay!(@ $each reflected [
            Vec2, Vec3, Vec3A, Vec4, Quat, Mat2, Mat3, Mat3A, Mat4, Affine2, Affine3A, //
            DVec2, DVec3, DVec4, DQuat, DMat2, DMat3, DMat4, DAffine2, DAffine3, //
            I8Vec2, I8Vec3, I8Vec4, U8Vec2, U8Vec3, U8Vec4, I16Vec2, I16Vec3, I16Vec4, //
            U16Vec2, U16Vec3, U16Vec4, IVec2, IVec3, IVec4, UVec2, UVec3, UVec4, //
            I64Vec2, I64Vec3, I64Vec4, U64Vec2, U64Vec3, U64Vec4, //
        ]);
        // the header lists overlays in this order: keep the pointer-sized vectors between these two groups
        for_each_overlay!(@ $each not_reflected [
            USizeVec2, USizeVec3, USizeVec4, ISizeVec2, ISizeVec3, ISizeVec4,
        ]);
        for_each_overlay!(@ $each reflected [
            BVec2, BVec3, BVec4, EulerRot, //
            Option<u8>, Option<u16>, Option<u32>, Option<u64>, Option<i8>, Option<i16>, //
            Option<i32>, Option<i64>, Option<usize>, Option<isize>, Option<f32>, Option<f64>, //
            Option<Vec2>, Option<Vec3>, Option<Vec4>, Option<Quat>, Option<DVec2>, Option<DVec3>, //
            Option<DVec4>, Option<IVec2>, Option<IVec3>, Option<IVec4>, Option<UVec2>, //
            Option<UVec3>, Option<UVec4>, //
            Option<NonZeroU8>, Option<NonZeroU16>, Option<NonZeroU32>, Option<NonZeroU64>, //
            Option<NonZeroI8>, Option<NonZeroI16>, Option<NonZeroI32>, Option<NonZeroI64>, //
            Option<NonZeroUsize>, Option<NonZeroIsize>, //
            bevy_ecs::entity::Entity, Option<bevy_ecs::entity::Entity>,
        ]);
        #[cfg(feature = "bevy_math")]
        for_each_overlay!(@ $each reflected [
            bevy_math::Rect, bevy_math::IRect, bevy_math::URect, bevy_math::Dir2, bevy_math::Dir3,
            bevy_math::Dir3A, bevy_math::Rot2, bevy_math::Isometry2d, bevy_math::Isometry3d,
        ]);
        #[cfg(feature = "bevy_shape")]
        for_each_overlay!(@ $each reflected [
            bevy_shape::Circle, bevy_shape::Sphere, bevy_shape::Ray2d, bevy_shape::Ray3d,
            bevy_shape::Aabb2d, bevy_shape::Aabb3d, bevy_shape::BoundingCircle, bevy_shape::BoundingSphere,
        ]);
        #[cfg(feature = "bevy_transform")]
        for_each_overlay!(@ $each reflected [
            bevy_transform::components::Transform, bevy_transform::components::GlobalTransform,
        ]);
        #[cfg(feature = "bevy_color")]
        for_each_overlay!(@ $each reflected [
            bevy_color::Srgba, bevy_color::LinearRgba, bevy_color::Hsla, bevy_color::Hsva,
            bevy_color::Hwba, bevy_color::Laba, bevy_color::Lcha, bevy_color::Oklaba, bevy_color::Oklcha,
            bevy_color::Xyza, bevy_color::Okhsla, bevy_color::Okhsva, bevy_color::Okhwba, bevy_color::Color,
        ]);
    }};
    (@ $each:ident $reflected:ident [$($ty:ty),* $(,)?]) => {
        $($each!($ty, $reflected);)*
    };
}
use for_each_overlay;
