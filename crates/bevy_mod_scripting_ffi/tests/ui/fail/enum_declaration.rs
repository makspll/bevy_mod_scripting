//! Expect: a data variant without a probe, a missing variant (non-exhaustive match), a 3-byte tag, `#[opaque]` in a
//! variant (variant fields are public), `#[zst]` on a field that isn't zero-sized, `#[probe = _]` in a variant (here
//! a one-variant enum would pass with the low byte of `_1` as its "tag")
#[path = "../support/foreign.rs"]
mod foreign;
use bevy_mod_scripting_ffi::unsafe_c_overlay;

unsafe_c_overlay! {
    enum foreign::Shape as NoProbeC {
        #[tag] tag: [u8; 4],
        Circle { #[probe = 1.1] _0: f32 },
        Rect { #[probe = _] w: f32, #[probe = _] h: f32 },
        Empty {},
    }
}

unsafe_c_overlay! {
    enum foreign::Shape as MissingVariantC {
        #[tag] tag: [u8; 4],
        #[probe(foreign::Shape::Circle(1.1))]
        Circle { #[probe = 1.1] _0: f32 },
        Empty {},
    }
}

unsafe_c_overlay! {
    enum foreign::NarrowTag as ThreeByteTagC {
        #[tag] tag: [u8; 3],
        #[probe(foreign::NarrowTag::A(0x1122_3344))]
        A { #[pad] _p0: [u8; 1], #[probe = 0x1122_3344] _0: u32 },
        B {},
    }
}

unsafe_c_overlay! {
    enum foreign::Pair as OpaqueVariantC {
        #[tag] tag: [u8; 4],
        #[probe(foreign::Pair::A(0x1122_3344, 0x5566_7788))]
        A { #[opaque] #[probe = 0x1122_3344] _0: u32, #[probe = 0x5566_7788] _1: u32 },
        #[probe(foreign::Pair::B(0x1122_3344, 0x5566_7788))]
        B { #[probe = 0x1122_3344] _0: u32, #[probe = 0x5566_7788] _1: u32 },
    }
}

unsafe_c_overlay! {
    enum foreign::Marked as NotZeroSizedC {
        #[tag] tag: [u8; 4],
        #[probe(foreign::Marked::A(0x1122_3344, core::marker::PhantomData))]
        A { #[zst] _0: u32, #[zst] _1: core::marker::PhantomData<u8> },
        B {},
    }
}

unsafe_c_overlay! {
    enum foreign::Single as UnprobedC {
        #[tag] tag: [u8; 1],
        #[probe(foreign::Single::A(0x11, 0x2233_4455))]
        A { #[probe = _] _0: u8, #[pad] _p0: [u8; 2], #[probe = _] _1: u32 },
    }
}

fn main() {}
