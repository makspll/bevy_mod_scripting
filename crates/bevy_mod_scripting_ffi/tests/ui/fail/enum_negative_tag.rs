//! Expect: a tag declared too narrow whose undeclared bytes are 0xFF in every variant (negative discriminants). The
//! 0xFF round trip rebuilds the real tag, the 0x00 one doesn't: `enum value has invalid tag: 0x000000ff`
#[path = "../support/foreign.rs"]
mod foreign;
use bevy_mod_scripting_ffi::unsafe_c_overlay;

unsafe_c_overlay! {
    enum foreign::NegativeTag as NegativeTagC {
        #[tag] tag: [u8; 1],
        #[probe(foreign::NegativeTag::A(0x1122_3344))]
        A { #[pad] _p0: [u8; 3], #[probe = 0x1122_3344] _0: u32 },
        B {},
    }
}

fn main() {}
