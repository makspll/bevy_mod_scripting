//! What scripts see of an overlay at runtime: its C declaration, and the fields and variants they can name.
//!
//! Lua builds its views from this (LuaJIT computes the offsets itself from the same C declaration, with
//! `ffi.offsetof`), and finds the overlay of a component through the [`ReflectFfiField`] type data.

use bevy_reflect::{CreateTypeData, Reflect, TypeRegistry};

use crate::{CDecl, FfiField};

/// The script-visible shape of a [`FfiField`] type, see [`overlay_info`].
#[derive(Clone, Copy, Debug)]
pub struct OverlayInfo {
    /// The Rust type's name, `core::any::type_name`.
    pub type_name: fn() -> &'static str,
    /// The C declaration, a scalar when its `cdef` is empty.
    pub c_decl: CDecl,
    /// [`FfiField::C_READ_ONLY`]: scripts must not write it.
    pub c_read_only: bool,
    /// [`FfiField::FIELDS`].
    pub fields: &'static [OverlayField],
    /// [`FfiField::OVERLAY_VARIANTS`].
    pub variants: &'static [OverlayVariant],
}

impl OverlayInfo {
    /// A C scalar: a number or a boolean in scripts.
    pub fn is_scalar(&self) -> bool {
        self.c_decl.cdef.is_empty()
    }

    /// An enum overlay, read by its tag.
    pub fn is_enum(&self) -> bool {
        !self.variants.is_empty()
    }
}

/// A field of an overlay which scripts can name: not a pad, not `#[opaque]`.
#[derive(Clone, Copy, Debug)]
pub struct OverlayField {
    /// Its name, the same in Rust and C (`_0` for tuple fields).
    pub name: &'static str,
    /// What its type looks like.
    pub info: fn() -> OverlayInfo,
}

/// A variant of an enum overlay.
#[derive(Clone, Copy, Debug)]
pub struct OverlayVariant {
    /// Its name, also the name of its payload struct in the C union (when it has fields).
    pub name: &'static str,
    /// Its tag bytes in memory order, empty for the `#[untagged]` variant of a niche enum (every value whose tag is no
    /// other variant's).
    pub tag: &'static [u8],
    /// The offset of the tag bytes.
    pub tag_offset: usize,
    /// Its fields scripts can name, members of the payload struct.
    pub fields: &'static [OverlayField],
}

/// The [`OverlayInfo`] of `T`.
pub const fn overlay_info<T: FfiField>() -> OverlayInfo {
    OverlayInfo {
        type_name: core::any::type_name::<T>,
        c_decl: T::C_DECL,
        c_read_only: T::C_READ_ONLY,
        fields: T::FIELDS,
        variants: T::OVERLAY_VARIANTS,
    }
}

/// Type data of types with an overlay, so scripts can find it from a component's `TypeId`.
///
/// Registered for the built-in overlays by [`register_overlay_type_data`], and for your own with
/// `app.register_type_data::<MyComponent, ReflectFfiField>()` (or `#[reflect(FfiField)]`) after writing its overlay with
/// [`unsafe_c_overlay!`](crate::unsafe_c_overlay).
#[derive(Clone, Copy, Debug)]
pub struct ReflectFfiField {
    /// The overlay.
    pub info: fn() -> OverlayInfo,
    /// `size_of` the type.
    pub size: usize,
    /// `align_of` the type.
    pub align: usize,
    /// Copies a value of the type from its bytes.
    ///
    /// # Safety
    /// The bytes are a valid value of the type.
    pub read_value: unsafe fn(*const u8) -> Box<dyn Reflect>,
}

/// # Safety
/// `bytes` are the bytes of a `T`.
unsafe fn read_value<T: Reflect + Copy>(bytes: *const u8) -> Box<dyn Reflect> {
    // Safety: promised by the caller, `T: Copy` so the copy owns nothing the original owns too
    Box::new(unsafe { bytes.cast::<T>().read_unaligned() })
}

/// `Copy`: scripts hold copies of the values, which Rust reads from their bytes
impl<T: FfiField + Reflect + Copy> CreateTypeData<T> for ReflectFfiField {
    fn create_type_data(_input: ()) -> Self {
        Self {
            info: overlay_info::<T>,
            size: size_of::<T>(),
            align: align_of::<T>(),
            read_value: read_value::<T>,
        }
    }
}

/// Registers [`ReflectFfiField`] for the types with a built-in overlay scripts use as components, resources or values
/// (per enabled feature), and the types themselves if they aren't registered yet.
pub fn register_overlay_type_data(registry: &mut TypeRegistry) {
    macro_rules! register {
        ($($ty:ty),* $(,)?) => {$(
            registry.register::<$ty>();
            registry.register_type_data::<$ty, ReflectFfiField>();
        )*};
    }
    register!(
        glam::Vec2,
        glam::Vec3,
        glam::Vec3A,
        glam::Vec4,
        glam::DVec2,
        glam::DVec3,
        glam::DVec4,
        glam::IVec2,
        glam::IVec3,
        glam::IVec4,
        glam::UVec2,
        glam::UVec3,
        glam::UVec4,
        glam::BVec2,
        glam::BVec3,
        glam::BVec4,
        glam::Quat,
        glam::DQuat,
        glam::Mat2,
        glam::Mat3,
        glam::Mat3A,
        glam::Mat4,
        glam::DMat2,
        glam::DMat3,
        glam::DMat4,
        glam::Affine2,
        glam::Affine3A,
        glam::DAffine2,
        glam::DAffine3,
    );
    #[cfg(feature = "bevy_math")]
    register!(
        bevy_math::Dir2,
        bevy_math::Dir3,
        bevy_math::Dir3A,
        bevy_math::Rot2,
        bevy_math::Rect,
        bevy_math::IRect,
        bevy_math::URect,
        bevy_math::Isometry2d,
        bevy_math::Isometry3d,
    );
    #[cfg(feature = "bevy_transform")]
    register!(
        bevy_transform::components::Transform,
        bevy_transform::components::GlobalTransform,
    );
}
