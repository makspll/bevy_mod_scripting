//! Overlays over `bevy_math` types.

use bevy_math::{Dir2, Dir3, Dir3A, IRect, Isometry2d, Isometry3d, Rect, Rot2, URect};
use glam::{IVec2, Quat, UVec2, Vec2, Vec3, Vec3A};

use crate::unsafe_c_overlay;

unsafe_c_overlay! {
    // SAFETY: `#[repr(C)]`, public fields, any values valid
    #[probe(Rect { min: Vec2::new(1.1, 2.2), max: Vec2::new(3.3, 4.4) })]
    Rect as RectC {
        #[probe = Vec2::new(1.1, 2.2)] min: Vec2,
        #[probe = Vec2::new(3.3, 4.4)] max: Vec2,
    }
}

unsafe_c_overlay! {
    // SAFETY: as `Rect`
    #[probe(IRect { min: IVec2::new(0x0102_0304, 0x0506_0708), max: IVec2::new(0x090A_0B0C, 0x0D0E_0F11) })]
    IRect as IRectC {
        #[probe = IVec2::new(0x0102_0304, 0x0506_0708)] min: IVec2,
        #[probe = IVec2::new(0x090A_0B0C, 0x0D0E_0F11)] max: IVec2,
    }
}

unsafe_c_overlay! {
    // SAFETY: as `Rect`
    #[probe(URect { min: UVec2::new(0x0102_0304, 0x0506_0708), max: UVec2::new(0x090A_0B0C, 0x0D0E_0F11) })]
    URect as URectC {
        #[probe = UVec2::new(0x0102_0304, 0x0506_0708)] min: UVec2,
        #[probe = UVec2::new(0x090A_0B0C, 0x0D0E_0F11)] max: UVec2,
    }
}

// directions and rotations keep an invariant (unit length): `#[read_only]`, so C can read but not break them
const FRAC_1_SQRT_2: f32 = core::f32::consts::FRAC_1_SQRT_2;
/// `1 / sqrt(3)` as bevy writes it, so the bytes match `Dir3::ALL_VERTICES[0]`
const FRAC_1_SQRT_3: f32 = 0.577_350_26_f32;

unsafe_c_overlay! {
    // SAFETY: a private `Vec2`, every value valid (unit length is an invariant, not validity: `#[read_only]`)
    #[probe(Dir2::NORTH_EAST)]
    #[read_only]
    Dir2 as Dir2C {
        #[opaque] #[probe = Vec2::splat(FRAC_1_SQRT_2)] _0: Vec2,
    }
}

unsafe_c_overlay! {
    // SAFETY: as `Dir2`
    #[probe(Dir3::ALL_VERTICES[0])]
    #[read_only]
    Dir3 as Dir3C {
        #[opaque] #[probe = Vec3::splat(FRAC_1_SQRT_3)] _0: Vec3,
    }
}

unsafe_c_overlay! {
    // SAFETY: as `Dir2`. No const constructor with distinct bytes, so the probe transmutes a unit `Vec3A` (same
    // size, checked by the compiler; the probe checks the offset)
    #[probe(unsafe { core::mem::transmute::<Vec3A, Dir3A>(Vec3A::splat(FRAC_1_SQRT_3)) })]
    #[read_only]
    Dir3A as Dir3AC {
        #[opaque] #[probe = Vec3A::splat(FRAC_1_SQRT_3)] _0: Vec3A,
    }
}

unsafe_c_overlay! {
    // SAFETY: public fields, every value valid (`cos² + sin² = 1` is an invariant: `#[read_only]`)
    #[probe(Rot2 { cos: 0.6, sin: 0.8 })]
    #[read_only]
    Rot2 as Rot2C {
        #[probe = 0.6] cos: f32,
        #[probe = 0.8] sin: f32,
    }
}

unsafe_c_overlay! {
    // SAFETY: public fields; `rotation` is read-only through `Rot2`
    #[probe(Isometry2d { rotation: Rot2 { cos: 0.6, sin: 0.8 }, translation: Vec2::new(1.1, 2.2) })]
    Isometry2d as Isometry2dC {
        #[probe = Rot2 { cos: 0.6, sin: 0.8 }] rotation: Rot2,
        #[probe = Vec2::new(1.1, 2.2)] translation: Vec2,
    }
}

const ISO_ROTATION: Quat = Quat::from_xyzw(1.1, 2.2, 3.3, 4.4);
const ISO_TRANSLATION: Vec3A = Vec3A::new(5.1, 6.6, 7.7);

unsafe_c_overlay! {
    // SAFETY: public fields, any values valid
    #[probe(Isometry3d { rotation: ISO_ROTATION, translation: ISO_TRANSLATION })]
    Isometry3d as Isometry3dC {
        #[probe = ISO_ROTATION] rotation: Quat,
        #[probe = ISO_TRANSLATION] translation: Vec3A,
    }
}
