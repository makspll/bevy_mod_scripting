//! Overlays over core types.

use crate::unsafe_c_overlay;

/// The tag width of `Option<T>` for a niche-free `T`: rustc widens the tag to the payload's alignment when an integer
/// has exactly that size and alignment on the target (`Integer::for_align`), else keeps one byte. glam's SIMD `Vec4`
/// gets a 16-byte tag on x86_64 (`u128` is 16-aligned there), a 1-byte one on s390x (8-aligned `u128`). A wrong guess
/// fails the build: the tag reads padding, the payload probe fails, or the poisoned round trip isn't a valid `Option`.
const fn tag_len<T>() -> usize {
    let align = align_of::<T>();
    let widens = match align {
        2 => align_of::<u16>() == 2,
        4 => align_of::<u32>() == 4,
        8 => align_of::<u64>() == 8,
        16 => align_of::<u128>() == 16,
        _ => false,
    };
    if widens { align } else { 1 }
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

macro_rules! nonzero_options {
    ($($ty:ident as $name:ident = $probe:expr;)*) => {$(
        unsafe_c_overlay! {
            // SAFETY: niche-filled, `None` is the invalid zero of `Some`'s field (checked)
            enum Option<core::num::$ty> as $name {
                #[tag] tag: [u8; size_of::<core::num::$ty>()],
                #[untagged]
                #[probe(Some(core::num::$ty::new($probe).unwrap()))]
                Some { #[probe = core::num::$ty::new($probe).unwrap()] _0: core::num::$ty },
                None {},
            }
        }
    )*};
}

nonzero_options! {
    NonZeroU8 as OptionNonZeroU8C = 0x11;
    NonZeroU16 as OptionNonZeroU16C = 0x1122;
    NonZeroU32 as OptionNonZeroU32C = 0x1122_3344;
    NonZeroU64 as OptionNonZeroU64C = 0x1122_3344_5566_7788;
    NonZeroI8 as OptionNonZeroI8C = 0x11;
    NonZeroI16 as OptionNonZeroI16C = 0x1122;
    NonZeroI32 as OptionNonZeroI32C = 0x1122_3344;
    NonZeroI64 as OptionNonZeroI64C = 0x1122_3344_5566_7788;
    NonZeroUsize as OptionNonZeroUSizeC = usize::from_ne_bytes([0x11; size_of::<usize>()]);
    NonZeroIsize as OptionNonZeroISizeC = isize::from_ne_bytes([0x11; size_of::<isize>()]);
}
