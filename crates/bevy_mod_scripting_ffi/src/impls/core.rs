//! Overlays over core types.

use crate::unsafe_c_overlay;

/// The tag width of `Option<T>` for a niche-free `T`: rustc widens the tag up to the payload's alignment. A wrong
/// guess fails the build (the tag reads padding, or the payload probe fails), and 16-byte tags are declared as 8 plus
/// padding.
const fn tag_len<T>() -> usize {
    if align_of::<T>() < 8 {
        align_of::<T>()
    } else {
        8
    }
}

macro_rules! options {
    ($($ty:ty as $name:ident = $probe:expr;)*) => {$(
        unsafe_c_overlay! {
            // SAFETY: `T` has no niche (checked), so `None` and `Some` are told apart by a tag before the payload
            enum Option<$ty> as $name {
                #[tag] tag: [u8; tag_len::<$ty>()],
                None {},
                #[probe(Some($probe))]
                Some {
                    #[pad] _p0: [u8; align_of::<$ty>() - tag_len::<$ty>()],
                    #[probe = $probe] _0: $ty,
                },
            }
        }
    )*};
}

options! {
    u8 as OptionU8C = 0x11;
    u16 as OptionU16C = 0x1122;
    u32 as OptionU32C = 0x1122_3344;
    u64 as OptionU64C = 0x1122_3344_5566_7788;
    i8 as OptionI8C = 0x11;
    i16 as OptionI16C = 0x1122;
    i32 as OptionI32C = 0x1122_3344;
    i64 as OptionI64C = 0x1122_3344_5566_7788;
    usize as OptionUSizeC = usize::from_ne_bytes([0x11; size_of::<usize>()]);
    isize as OptionISizeC = isize::from_ne_bytes([0x11; size_of::<isize>()]);
    f32 as OptionF32C = 1.1;
    f64 as OptionF64C = 1.1;
    glam::Vec2 as OptionVec2C = glam::Vec2::new(1.1, 2.2);
    glam::Vec3 as OptionVec3C = glam::Vec3::new(1.1, 2.2, 3.3);
    glam::Vec4 as OptionVec4C = glam::Vec4::new(1.1, 2.2, 3.3, 4.4);
    glam::Quat as OptionQuatC = glam::Quat::from_xyzw(1.1, 2.2, 3.3, 4.4);
    glam::DVec2 as OptionDVec2C = glam::DVec2::new(1.1, 2.2);
    glam::DVec3 as OptionDVec3C = glam::DVec3::new(1.1, 2.2, 3.3);
    glam::DVec4 as OptionDVec4C = glam::DVec4::new(1.1, 2.2, 3.3, 4.4);
    glam::IVec2 as OptionIVec2C = glam::IVec2::new(0x1122_3344, 0x5566_7788);
    glam::IVec3 as OptionIVec3C = glam::IVec3::new(0x1122_3344, 0x5566_7788, 0x1A2B_3C4D);
    glam::IVec4 as OptionIVec4C = glam::IVec4::new(0x1122_3344, 0x5566_7788, 0x1A2B_3C4D, 0x5E6F_7A1B);
    glam::UVec2 as OptionUVec2C = glam::UVec2::new(0x1122_3344, 0x5566_7788);
    glam::UVec3 as OptionUVec3C = glam::UVec3::new(0x1122_3344, 0x5566_7788, 0x1A2B_3C4D);
    glam::UVec4 as OptionUVec4C = glam::UVec4::new(0x1122_3344, 0x5566_7788, 0x1A2B_3C4D, 0x5E6F_7A1B);
}

#[cfg(test)]
mod tests {
    use core::mem::transmute;

    use super::*;
    use crate::FfiField;

    type Overlay<T> = <T as FfiField>::Overlay;

    #[test]
    fn enum_overlays_mirror_real_values() {
        // SAFETY: an overlay has the size of its type, and every value of the type is a valid overlay
        unsafe {
            let some: OptionF32C = transmute(Some(2.5f32));
            let none: OptionF32C = transmute(None::<f32>);
            assert_eq!((some.tag, some.Some._0), (OptionF32C::TAG_Some, 2.5));
            assert_eq!(none.tag, OptionF32C::TAG_None);
            assert_ne!(OptionF32C::TAG_None, OptionF32C::TAG_Some);

            // switching variant: write the payload, then the tag
            let mut v: OptionVec3C = transmute(None::<glam::Vec3>);
            v.Some._0 =
                transmute::<glam::Vec3, Overlay<glam::Vec3>>(glam::Vec3::new(1.0, 2.0, 3.0));
            v.tag = OptionVec3C::TAG_Some;
            assert_eq!(
                transmute::<OptionVec3C, Option<glam::Vec3>>(v),
                Some(glam::Vec3::new(1.0, 2.0, 3.0))
            );

            for rot in [glam::EulerRot::ZYX, glam::EulerRot::XZXEx] {
                let tag = transmute::<glam::EulerRot, Overlay<glam::EulerRot>>(rot).tag;
                let expected = match rot {
                    glam::EulerRot::ZYX => Overlay::<glam::EulerRot>::TAG_ZYX,
                    _ => Overlay::<glam::EulerRot>::TAG_XZXEx,
                };
                assert_eq!(tag, expected);
            }
        }

        // only the tag is initialized in every variant
        assert_eq!(
            <Option<f32> as FfiField>::INIT_MASK,
            &[true, true, true, true, false, false, false, false]
        );
        const {
            assert!(!<Option<f32> as FfiField>::NICHE_FREE && <glam::Vec3 as FfiField>::NICHE_FREE);
            assert!(!<glam::BVec2 as FfiField>::NICHE_FREE);
        }
        assert_eq!(
            <Option<f32> as FfiField>::C_DECL.cdef,
            "typedef union __attribute__((aligned(4))) OptionF32C { const uint32_t tag; \
             struct { const uint32_t _tag; float _0; } Some; } OptionF32C;\n"
        );
    }
}
