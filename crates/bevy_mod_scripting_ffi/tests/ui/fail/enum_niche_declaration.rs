//! Expect: two `#[untagged]` variants, an `#[untagged]` variant without fields (it holds the tag), and a tag after pads
//! with no `#[untagged]` variant holding it (a tag of its own is at offset 0)
#[path = "../support/foreign.rs"]
mod foreign;
use bevy_mod_scripting_ffi::unsafe_c_overlay;

unsafe_c_overlay! {
    enum foreign::Niche as TwoUntaggedC {
        #[tag] tag: [u8; 1],
        #[untagged]
        #[probe(foreign::Niche::A(true))]
        A { #[probe = true] _0: bool },
        #[untagged]
        B {},
    }
}

unsafe_c_overlay! {
    enum foreign::Niche as UnitUntaggedC {
        #[tag] tag: [u8; 1],
        #[probe(foreign::Niche::A(true))]
        A { #[probe = true] _0: bool },
        #[untagged]
        B {},
    }
}

unsafe_c_overlay! {
    enum foreign::Shape as PaddedTagC {
        #[pad] _p0: [u8; 4],
        #[tag] tag: [u8; 4],
        #[probe(foreign::Shape::Circle(1.1))]
        Circle { #[probe = 1.1] _0: f32 },
        #[probe(foreign::Shape::Rect { w: 1.1, h: 2.2 })]
        Rect { #[probe = 1.1] w: f32, #[probe = 2.2] h: f32 },
        Empty {},
    }
}

fn main() {}
