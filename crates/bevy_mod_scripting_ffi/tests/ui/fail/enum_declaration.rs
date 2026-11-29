//! Expect: a data variant without a probe, a missing variant (non-exhaustive match), a 3-byte tag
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

fn main() {}
