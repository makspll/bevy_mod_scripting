//! Expect: the tag is 4 bytes, declared as 1 plus padding. Every other check passes on little-endian, the round trip
//! with poisoned padding (`TAG_S`, 0xFF in the pad) is not a valid `Wide`
#[path = "../support/foreign.rs"]
mod foreign;
use bevy_mod_scripting_ffi::unsafe_c_overlay;

unsafe_c_overlay! {
    enum foreign::Wide as WideC {
        #[tag] tag: [u8; 1],
        N {},
        #[probe(foreign::Wide::S(0x1122_3344))]
        S { #[pad] _p0: [u8; 3], #[probe = 0x1122_3344] _0: u32 },
    }
}

fn main() {}
