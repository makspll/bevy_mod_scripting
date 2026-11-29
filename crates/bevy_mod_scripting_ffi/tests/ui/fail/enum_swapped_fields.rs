//! Expect: the payload probe of `Rect` fails, its fields are declared in the wrong order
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

fn main() {}
