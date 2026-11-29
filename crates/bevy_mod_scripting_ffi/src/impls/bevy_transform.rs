//! Overlays over `bevy_transform` types.

use bevy_transform::components::{GlobalTransform, Transform};
use glam::{Affine3A, Mat3A, Quat, Vec3, Vec3A};

use crate::unsafe_c_overlay;

const TRANSLATION: Vec3 = Vec3::new(1.1, 2.2, 3.3);
const ROTATION: Quat = Quat::from_xyzw(4.4, 5.1, 6.6, 7.7);
const SCALE: Vec3 = Vec3::new(8.8, 9.9, 1.3);

unsafe_c_overlay! {
    // SAFETY: plain public fields, any values valid. rustc puts `rotation` first; glam's SIMD `Quat` is 16-aligned,
    // which pads the end to 48 bytes (40 with the scalar backend)
    #[probe(Transform { translation: TRANSLATION, rotation: ROTATION, scale: SCALE })]
    Transform as TransformC {
        #[probe = ROTATION] rotation: Quat,
        #[probe = TRANSLATION] translation: Vec3,
        #[probe = SCALE] scale: Vec3,
        #[pad] _p0: [u8; size_of::<Transform>() - 40],
    }
}

const AFFINE: Affine3A = Affine3A {
    matrix3: Mat3A::from_cols(
        Vec3A::new(1.1, 2.2, 3.3),
        Vec3A::new(4.4, 5.1, 6.6),
        Vec3A::new(7.7, 8.8, 9.9),
    ),
    translation: Vec3A::new(1.3, 1.4, 1.6),
};

unsafe_c_overlay! {
    // SAFETY: `GlobalTransform` wraps a private `Affine3A`, every value valid. It has no const constructor with
    // distinct bytes, so the probe transmutes one (same size, checked by the compiler; the probe checks the offset)
    #[probe(unsafe { core::mem::transmute::<Affine3A, GlobalTransform>(AFFINE) })]
    GlobalTransform as GlobalTransformC {
        #[opaque] #[probe = AFFINE] _0: Affine3A,
    }
}
