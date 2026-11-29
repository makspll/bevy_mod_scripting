//! Expect, one per overlay: every real field of a variant must be declared. Hidden were: `B`'s `bool` (whose niche
//! holds the tag), `A`'s `u32` (there is no tag, the "tag" is its low byte), `B`'s second `u32`, and `Flag`'s `u8`
#[path = "../support/foreign.rs"]
mod foreign;
use bevy_mod_scripting_ffi::unsafe_c_overlay;

unsafe_c_overlay! {
    enum foreign::NicheFill as NicheFillC {
        #[tag] tag: [u8; 1],
        #[probe(foreign::NicheFill::A(0x11))]
        A { #[probe = 0x11] _0: u8 },
        #[probe(foreign::NicheFill::B(0x11, true))]
        B { #[probe = 0x11] _0: u8 },
    }
}

unsafe_c_overlay! {
    enum foreign::Single as SingleC {
        #[tag] tag: [u8; 1],
        #[probe(foreign::Single::A(0x11, 0x2233_4455))]
        A { #[pad] _p0: [u8; 3], #[probe = 0x11] _0: u8 },
    }
}

unsafe_c_overlay! {
    enum foreign::Pair as PairC {
        #[tag] tag: [u8; 4],
        #[probe(foreign::Pair::A(0x1122_3344, 0x5566_7788))]
        A { #[probe = 0x1122_3344] _0: u32, #[probe = 0x5566_7788] _1: u32 },
        #[probe(foreign::Pair::B(0x1122_3344, 0x5566_7788))]
        B { #[probe = 0x1122_3344] _0: u32 },
    }
}

unsafe_c_overlay! {
    enum foreign::Hidden as HiddenC {
        #[tag] tag: [u8; 1],
        N {},
        #[probe(foreign::Hidden::S(0x1122_3344))]
        S { #[pad] _p0: [u8; 3], #[probe = 0x1122_3344] _0: u32 },
        #[probe(foreign::Hidden::Flag(0x11))]
        Flag {},
    }
}

fn main() {}
