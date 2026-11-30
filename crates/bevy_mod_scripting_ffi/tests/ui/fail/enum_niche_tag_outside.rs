//! Expect: the tag declared over `Gap`'s padding (byte 3), outside the fields of the `#[untagged]` variant holding it
#[path = "../support/foreign.rs"]
mod foreign;
use bevy_mod_scripting_ffi::unsafe_c_overlay;
use core::num::NonZeroU8;

unsafe_c_overlay! {
    #[probe(foreign::Gap::new(0x1122, NonZeroU8::new(0x33).unwrap()))]
    foreign::Gap as GapC {
        #[probe = 0x1122] a: u16,
        #[probe = NonZeroU8::new(0x33).unwrap()] b: NonZeroU8,
        #[pad] _p0: [u8; 1],
    }
}

unsafe_c_overlay! {
    enum foreign::GapNiche as GapNicheC {
        #[pad] _p0: [u8; 3],
        #[tag] tag: [u8; 1],
        #[untagged]
        #[probe(foreign::GapNiche::A(foreign::Gap::new(0x1122, NonZeroU8::new(0x33).unwrap())))]
        A { #[probe = foreign::Gap::new(0x1122, NonZeroU8::new(0x33).unwrap())] _0: foreign::Gap },
        B {},
    }
}

fn main() {}
