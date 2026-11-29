//! Expect, one per overlay: a probe of another variant, tags that only differ outside the declared tag, a tag over
//! padding, and a payload with a niche
#[path = "../support/foreign.rs"]
mod foreign;
use bevy_mod_scripting_ffi::unsafe_c_overlay;

unsafe_c_overlay! {
    enum foreign::Shape as WrongVariantC {
        #[tag] tag: [u8; 4],
        #[probe(foreign::Shape::Rect { w: 1.1, h: 2.2 })]
        Circle { #[probe = 1.1] _0: f32 },
        #[probe(foreign::Shape::Rect { w: 1.1, h: 2.2 })]
        Rect { #[probe = 1.1] w: f32, #[probe = 2.2] h: f32 },
        Empty {},
    }
}

unsafe_c_overlay! {
    enum foreign::HighTag as HighTagC {
        #[tag] tag: [u8; 1],
        #[probe(foreign::HighTag::A(0x1122))]
        A { #[pad] _p0: [u8; 1], #[probe = 0x1122] _0: u16 },
        #[probe(foreign::HighTag::B(0x1122))]
        B { #[pad] _p0: [u8; 1], #[probe = 0x1122] _0: u16 },
    }
}

unsafe_c_overlay! {
    enum foreign::NarrowTag as NarrowTagC {
        #[tag] tag: [u8; 4],
        #[probe(foreign::NarrowTag::A(0x1122_3344))]
        A { #[probe = 0x1122_3344] _0: u32 },
        B {},
    }
}

unsafe_c_overlay! {
    enum foreign::Niche as NicheC {
        #[tag] tag: [u8; 1],
        #[probe(foreign::Niche::A(true))]
        A { #[probe = true] _0: bool },
        B {},
    }
}

fn main() {}
