//! Overlays over `bevy_color` types.

use bevy_color::{
    Color, Hsla, Hsva, Hwba, Laba, Lcha, LinearRgba, Okhsla, Okhsva, Okhwba, Oklaba, Oklcha, Srgba,
    Xyza,
};

use crate::unsafe_c_overlay;

/// Every colour space is four public `f32`s; `Color` is a tagged enum of them.
macro_rules! colors {
    ($($ty:ident as $name:ident { $a:ident, $b:ident, $c:ident, $d:ident })*) => {
        $(
            unsafe_c_overlay! {
                // SAFETY: four public `f32`s, any values valid
                #[probe($ty { $a: 1.1, $b: 2.2, $c: 3.3, $d: 4.4 })]
                $ty as $name {
                    #[probe = 1.1] $a: f32,
                    #[probe = 2.2] $b: f32,
                    #[probe = 3.3] $c: f32,
                    #[probe = 4.4] $d: f32,
                }
            }
        )*

        unsafe_c_overlay! {
            // SAFETY: a tagged enum, every payload niche-free (checked)
            enum Color as ColorC {
                #[tag] tag: [u8; 4],
                $(
                    #[probe(Color::$ty($ty { $a: 1.1, $b: 2.2, $c: 3.3, $d: 4.4 }))]
                    $ty { #[probe = $ty { $a: 1.1, $b: 2.2, $c: 3.3, $d: 4.4 }] _0: $ty },
                )*
            }
        }
    };
}

colors! {
    Srgba as SrgbaC { red, green, blue, alpha }
    LinearRgba as LinearRgbaC { red, green, blue, alpha }
    Hsla as HslaC { hue, saturation, lightness, alpha }
    Hsva as HsvaC { hue, saturation, value, alpha }
    Hwba as HwbaC { hue, whiteness, blackness, alpha }
    Laba as LabaC { lightness, a, b, alpha }
    Lcha as LchaC { lightness, chroma, hue, alpha }
    Oklaba as OklabaC { lightness, a, b, alpha }
    Oklcha as OklchaC { lightness, chroma, hue, alpha }
    Xyza as XyzaC { x, y, z, alpha }
    Okhsla as OkhslaC { hue, saturation, lightness, alpha }
    Okhsva as OkhsvaC { hue, saturation, value, alpha }
    Okhwba as OkhwbaC { hue, whiteness, blackness, alpha }
}
