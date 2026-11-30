//! Stand-ins for foreign types (tests are separate crates, so they can't overlay glam types directly).
#![allow(dead_code)]

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}
impl Vec3 {
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Mat3 {
    pub x_axis: Vec3,
    pub y_axis: Vec3,
    pub z_axis: Vec3,
}
impl Mat3 {
    pub const fn from_cols(x_axis: Vec3, y_axis: Vec3, z_axis: Vec3) -> Self {
        Self {
            x_axis,
            y_axis,
            z_axis,
        }
    }
}

/// Real padding: bytes 1..4 are uninitialized.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Foo {
    pub a: u8,
    pub b: u32,
}
impl Foo {
    pub const fn new(a: u8, b: u32) -> Self {
        Self { a, b }
    }
}

/// Nested overlay with padding inside the child.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FooPair {
    pub first: Foo,
    pub second: Foo,
}
impl FooPair {
    pub const fn new(first: Foo, second: Foo) -> Self {
        Self { first, second }
    }
}

/// Private fields: unreachable from the macro call site.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Handle {
    id: u32,
    generation: u32,
}
impl Handle {
    pub const fn new(id: u32, generation: u32) -> Self {
        Self { id, generation }
    }
}

/// Fields reached only through `Deref`, like glam's SIMD `Vec3A`.
#[repr(C, align(16))]
#[derive(Clone, Copy)]
pub struct Vec3A([f32; 4]);
#[repr(C)]
pub struct Xyz {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}
impl Vec3A {
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self([x, y, z, z])
    }
}
impl core::ops::Deref for Vec3A {
    type Target = Xyz;
    fn deref(&self) -> &Xyz {
        // SAFETY: Xyz is a repr(C) prefix of [f32; 4]
        unsafe { &*(self as *const Self).cast() }
    }
}

/// Contains an over-aligned field: `dir` sits at 16, the struct has align 16.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Velocity {
    pub speed: f32,
    pub dir: Vec3A,
}
impl Velocity {
    pub const fn new(speed: f32, dir: Vec3A) -> Self {
        Self { speed, dir }
    }
}

/// Bools: one non-zero value, so told apart by several probes.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Flags {
    pub a: bool,
    pub b: bool,
    pub c: bool,
}
impl Flags {
    pub const fn new(a: bool, b: bool, c: bool) -> Self {
        Self { a, b, c }
    }
}

/// Mixed sizes: `c` at 0, `a` at 2, `b` at 3.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Mixed {
    pub c: u16,
    pub a: u8,
    pub b: u8,
}
impl Mixed {
    pub const fn new(a: u8, b: u8, c: u16) -> Self {
        Self { c, a, b }
    }
}

/// A data enum: tag, then a tuple or named payload.
#[derive(Clone, Copy)]
pub enum Shape {
    Circle(f32),
    Rect { w: f32, h: f32 },
    Empty,
}

/// Explicit tags that differ only in the high byte.
#[repr(u16)]
#[derive(Clone, Copy)]
pub enum HighTag {
    A(u16) = 0x100,
    B(u16) = 0x200,
}

/// A `u8` tag followed by 3 bytes of padding before the payload.
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum NarrowTag {
    A(u32),
    B,
}

/// A niche: `B` lives in `A`'s invalid `bool` values.
#[derive(Clone, Copy)]
pub enum Niche {
    A(bool),
    B,
}

/// Niche-filled: byte 0 is `B`'s `bool`, so declaring `B { _0 }` alone would hide where the variant really lives.
#[derive(Clone, Copy)]
pub enum NicheFill {
    A(u8),
    B(u8, bool),
}

/// A single variant has no tag at all.
#[derive(Clone, Copy)]
pub enum Single {
    A(u8, u32),
}

/// Two dataful variants of the same size.
#[derive(Clone, Copy)]
pub enum Pair {
    A(u32, u32),
    B(u32, u32),
}

/// Three variants: a `u8` tag, `Flag`'s byte at 1, `S`'s `u32` at 4.
#[derive(Clone, Copy)]
pub enum Hidden {
    N,
    S(u32),
    Flag(u8),
}

/// The tag is 4 bytes, the first is enough to tell `N` and `S` apart on little-endian.
#[derive(Clone, Copy)]
pub enum Wide {
    N,
    S(u32),
}

/// A zero-sized field in a variant.
#[derive(Clone, Copy)]
pub enum Marked {
    A(u32, core::marker::PhantomData<u8>),
    B,
}

/// An enum inside a struct.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Holder {
    pub shape: Shape,
    pub x: u32,
}
impl Holder {
    pub const fn new(shape: Shape, x: u32) -> Self {
        Self { shape, x }
    }
}

/// Like bevy's `Entity`: a private niche field, before the generation on little-endian and after it on big-endian.
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct Id {
    #[cfg(target_endian = "little")]
    index: core::num::NonZeroU32,
    generation: u32,
    #[cfg(target_endian = "big")]
    index: core::num::NonZeroU32,
}
impl Id {
    /// The index in the low 32 bits, the generation in the high ones.
    #[allow(
        clippy::unwrap_used,
        reason = "a probe constructor, a zero index fails the build"
    )]
    pub const fn from_bits(bits: u64) -> Self {
        Self {
            index: core::num::NonZeroU32::new(bits as u32).unwrap(),
            generation: (bits >> 32) as u32,
        }
    }
}

/// A local `Option<Id>`: `None` lives in `index`'s invalid zero.
#[derive(Clone, Copy)]
pub enum MaybeId {
    Some(Id),
    None,
}

/// `#[repr(C)]`: `a` at 0, the niche `b` at 2, padding at 3.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Gap {
    pub a: u16,
    pub b: core::num::NonZeroU8,
}
impl Gap {
    pub const fn new(a: u16, b: core::num::NonZeroU8) -> Self {
        Self { a, b }
    }
}

/// Niche-filled at byte 2: `B` is `Gap::b == 0`.
#[derive(Clone, Copy)]
pub enum GapNiche {
    A(Gap),
    B,
}

/// Negative discriminants: the high bytes of every tag are 0xFF.
#[repr(i32)]
#[derive(Clone, Copy)]
pub enum NegativeTag {
    A(u32) = -1,
    B = -2,
}

/// A niche enum inside a struct.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Slot {
    pub target: Option<bevy_ecs::entity::Entity>,
    pub x: u32,
}
impl Slot {
    pub const fn new(target: Option<bevy_ecs::entity::Entity>, x: u32) -> Self {
        Self { target, x }
    }
}

#[derive(Clone)]
pub struct Named {
    pub name: String,
}
impl Named {
    pub const fn new() -> Self {
        Self {
            name: String::new(),
        }
    }
}
