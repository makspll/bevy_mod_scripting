//! Expect: the payload probe of `Rect` fails, its fields are declared in the wrong order; and the probe of a struct
//! declaring its enum field after the field that follows it
#[path = "../support/foreign.rs"]
mod foreign;
use bevy_mod_scripting_ffi::unsafe_c_overlay;

unsafe_c_overlay! {
    enum foreign::Shape as ShapeC {
        #[tag] tag: [u8; 4],
        #[probe(foreign::Shape::Circle(1.1))]
        Circle { #[probe = 1.1] _0: f32 },
        #[probe(foreign::Shape::Rect { w: 1.1, h: 2.2 })]
        Rect { #[probe = 2.2] h: f32, #[probe = 1.1] w: f32 },
        Empty {},
    }
}

unsafe_c_overlay! {
    #[probe(foreign::Holder::new(foreign::Shape::Rect { w: 1.1, h: 2.2 }, 0x1122_3344))]
    foreign::Holder as HolderC {
        #[probe = 0x1122_3344] x: u32,
        #[probe = foreign::Shape::Rect { w: 1.1, h: 2.2 }] shape: foreign::Shape,
    }
}

fn main() {}
