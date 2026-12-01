//! Compile-time verified `#[repr(C)]` overlays over foreign Rust types.
//!
//! An overlay is a C-compatible mirror of a type we don't control (e.g. `glam::Vec3`), which scripts can
//! read directly (e.g. through a LuaJIT `ffi.cdef`). Only types made of C scalars (and other overlays) are supported;
//! everything else goes through reflection.
//!
//! ```rust
//! # mod foreign {
//! #     #[repr(C)] #[derive(Clone, Copy)] pub struct Vec3 { pub x: f32, pub y: f32, pub z: f32 }
//! #     impl Vec3 { pub const fn new(x: f32, y: f32, z: f32) -> Self { Self { x, y, z } } }
//! # }
//! use bevy_mod_scripting_ffi::{unsafe_c_overlay, FfiField};
//!
//! unsafe_c_overlay! {
//!     // SAFETY: Vec3 is three f32s at 0/4/8
//!     #[probe(foreign::Vec3::new(1.1, 2.2, 3.3))]
//!     foreign::Vec3 as Vec3C {
//!         #[probe = 1.1] x: f32,
//!         #[probe = 2.2] y: f32,
//!         #[probe = 3.3] z: f32,
//!     }
//! }
//!
//! // the overlay is a C struct with the same bytes as the real type
//! let c: <foreign::Vec3 as FfiField>::Overlay = unsafe { core::mem::transmute(foreign::Vec3::new(1.0, 2.0, 3.0)) };
//! assert_eq!((c.x, c.y, c.z), (1.0, 2.0, 3.0));
//! ```
//!
//! # C declarations
//!
//! Every overlay carries its C declaration in [`FfiField::C_DECL`], named after the overlay (or `#[c_name = "Name"]`
//! next to `#[probe(..)]`). [`cdef`] gives the LuaJIT `ffi.cdef` for a set of overlays, field types first and each once:
//! ```text
//! typedef struct __attribute__((aligned(16))) Vec3AC { float x; float y; float z; float _w; } Vec3AC;
//! ```
//! [`c_header`] gives a C11 header with `_Static_assert`s of the Rust layout, compiled and round-tripped through real C
//! by `bevy_mod_scripting_ffi_c_tests` (UBSan and valgrind in CI). Overlays cross the boundary by pointer only.
//!
//! # Safety contract
//!
//! By invoking `unsafe_c_overlay!` you promise:
//! 1. every declared field lives inside the bytes of the type, at the offset implied by declaration order, with the declared type
//!    (the type check sees through `Deref`, a wrapper like `NotNan<f32>` declared as `f32` is yours to rule out)
//! 2. `#[pad]` bytes are real padding, or valid for any byte value (pads are `const` in C, but whole overlays are
//!    copied, e.g. `memcpy`)
//! 3. `#[probe = _]` fields are valid for any value of the type
//! 4. `#[opaque]` fields accept every value of their declared type (scripts can write them)
//!
//! Code writing an enum overlay keeps the tag one of the `TAG_*` constants, and writes `TAG_V` only once every field of
//! `V` is written. The tag is `const` in C: casting that away is only allowed on memory Rust created (an overlay object
//! defined in C is a `const` object there).
//!
//! Everything else is checked at compile time:
//!
//! | Rule | Check |
//! |---|---|
//! | field types are C scalars or overlays | `F: FfiField` |
//! | fields aligned, no overlap, all bytes covered, align matches | const layout builder |
//! | fields have the declared type | `let _: &F = &value.field` (works through `Deref`, so it catches mistakes, not `Deref` wrappers), skipped for `#[opaque]` fields (private or unnamed) |
//! | overlay alignment equals the real type's | `align_of::<Overlay>() == align_of::<T>()`, so overlays made outside Rust (e.g. `ffi.new`) can be read as `T` |
//! | offsets and sizes match the real type | probe: transmute the probe value into the overlay, compare each field's bytes |
//! | probes are strong | every byte of every probe value is non-zero, and its bytes occur exactly once in the probed type (fields probed with `_` aside) |
//! | every field is probed | `#[probe(..)]` on the type, `#[probe = ..]` (or `_`) on each non-pad field |
//!
//! Types whose fields can't all be told apart by one value (a `bool` has a single non-zero value) take several
//! `#[probe(..)]` constructors, and each field one value per probe, `#[probe(v0, v1, ..)]`. Then every byte must be
//! non-zero in at least one probe, and every field's bytes must occur exactly once in at least one probe:
//! ```text
//! #[probe(glam::BVec2::new(true, false))]
//! #[probe(glam::BVec2::new(false, true))]
//! glam::BVec2 as BVec2C {
//!     #[probe(true, false)] x: bool,
//!     #[probe(false, true)] y: bool,
//! }
//! ```
//! Padding whose size depends on the target or features is a const expression, e.g.
//! `#[pad] _p0: [u8; size_of::<glam::Affine2>() - size_of::<glam::Mat2>() - size_of::<glam::Vec2>()]`.
//! In C, pads are `const uint8_t` scalars (`_p0_0, _p0_1, ..`), since LuaJIT doesn't bounds-check arrays.
//!
//! `#[read_only]` next to `#[probe(..)]` makes every C field `const`, for types whose fields accept any value but
//! keep an invariant (`Dir3` is unit length, `Rot2` has `cos² + sin² = 1`). Fields of such a type are `const` too
//! (`Ray3d.direction`), see [`FfiField::C_READ_ONLY`].
//!
//! # Enums
//!
//! An enum overlay declares the tag, then every variant's payload after it, in the same builder format. Data variants
//! take a `#[probe(..)]` constructor, `_N` names tuple field `N`:
//! ```text
//! enum foreign::Shape as ShapeC {
//!     #[tag] tag: [u8; 4],
//!     #[probe(foreign::Shape::Circle(1.1))] Circle { #[probe = 1.1] _0: f32 },
//!     #[probe(foreign::Shape::Rect { w: 1.1, h: 2.2 })] Rect { #[probe = 1.1] w: f32, #[probe = 2.2] h: f32 },
//!     Empty {},
//! }
//! ```
//! The overlay is a union of the tag and one struct per data variant, each starting with the tag:
//! ```text
//! typedef union ShapeC { const uint32_t tag; struct { const uint32_t _tag; float _0; } Circle; .. } ShapeC;
//! ```
//! The tag values the compiler chose are `ShapeC::TAG_Circle`, .. (build-specific). Checked at compile time:
//! - every variant is declared (exhaustive `match`), and every field of it (a constructor from exactly the declared
//!   fields), zero-sized ones as `#[zst] _1: PhantomData<T>`
//! - each probe is its variant, the tag bytes are initialized and differ between variants
//! - the declared tag is the whole tag: each variant written as its tag and declared fields, 0x00 and then 0xFF in
//!   every other byte, reads back as that variant (a tag declared too narrow fails with rustc's
//!   `enum value has invalid tag: 0x..`)
//! - payloads pass the struct checks with every field probed (no `_`), and their types are [`FfiField::NICHE_FREE`]
//!   (else the compiler could keep the tag inside the payload)
//!
//! Tags are 1, 2, 4 or 8 bytes, or 16 (`BmsTag128`, two `uint64_t` words in memory order) for align-16 payloads.
//! An enum field of a struct overlay is probed by its tag and its probed variant's fields. One nested deeper (an enum
//! inside a struct field) can't be probed: that field takes `#[probe = _]`.
//!
//! ## Niches
//!
//! Types with invalid values (`NonZeroU32`, `bool` in an enum payload) are [`FfiField::C_READ_ONLY`] leaves: their C
//! fields are `const`, since a script writing `0` would make an invalid value. A niche enum keeps its other variants
//! in those invalid values, so it has no tag of its own: the `#[tag]` declares the bytes of the niche (after `#[pad]`s
//! if it doesn't start the type), and the `#[untagged]` variant, the one holding them, is every value whose tag bytes
//! are none of the `TAG_*`:
//! ```text
//! enum Option<Entity> as OptionEntityC {
//!     #[tag] tag: [u8; 4],                       // `Entity`'s index, `#[pad] _p0: [u8; 4]` before it on big-endian
//!     #[untagged] #[probe(Some(ENTITY))] Some { #[probe = ENTITY] _0: Entity },
//!     None {},                                   // `TAG_None`: the index no entity has
//! }
//! typedef union OptionEntityC { const uint32_t tag; struct { EntityC _0; } Some; } OptionEntityC;
//! ```
//! The tag must lie inside the untagged variant's fields; the other checks are those of tagged enums. Only one variant
//! can be untagged, so enums whose payloads sit around a niche (`enum E { A(u32, bool), B(u16) }`) aren't supported.
//!
//! Fields in the wrong order fail the probe:
//! ```compile_fail
//! # mod foreign {
//! #     #[repr(C)] #[derive(Clone, Copy)] pub struct Vec3 { pub x: f32, pub y: f32, pub z: f32 }
//! #     impl Vec3 { pub const fn new(x: f32, y: f32, z: f32) -> Self { Self { x, y, z } } }
//! # }
//! # use bevy_mod_scripting_ffi::unsafe_c_overlay;
//! unsafe_c_overlay! {
//!     #[probe(foreign::Vec3::new(1.1, 2.2, 3.3))]
//!     foreign::Vec3 as Vec3C {
//!         #[probe = 1.1] x: f32,
//!         #[probe = 3.3] z: f32,
//!         #[probe = 2.2] y: f32,
//!     }
//! }
//! ```
//!
//! Undeclared padding fails the layout check:
//! ```compile_fail
//! # mod foreign {
//! #     #[repr(C)] #[derive(Clone, Copy)] pub struct Foo { pub a: u8, pub b: u32 }
//! #     impl Foo { pub const fn new(a: u8, b: u32) -> Self { Self { a, b } } }
//! # }
//! # use bevy_mod_scripting_ffi::unsafe_c_overlay;
//! unsafe_c_overlay! {
//!     #[probe(foreign::Foo::new(0x11, 0x2233_4455))]
//!     foreign::Foo as FooC {
//!         #[probe = 0x11] a: u8,
//!         #[probe = 0x2233_4455] b: u32,
//!     }
//! }
//! ```
//!
//! A too-narrow private field hidden by padding fails the probe, because probe values have no zero bytes:
//! ```compile_fail
//! # mod foreign {
//! #     #[repr(C)] #[derive(Clone, Copy)] pub struct Handle { id: u32, generation: u32 }
//! #     impl Handle { pub const fn new(id: u32, generation: u32) -> Self { Self { id, generation } } }
//! # }
//! # use bevy_mod_scripting_ffi::unsafe_c_overlay;
//! unsafe_c_overlay! {
//!     #[probe(foreign::Handle::new(0x0102_0304, 0x0506_0708))]
//!     foreign::Handle as HandleC {
//!         #[opaque] #[probe = 0x0102] id: u16,
//!         #[pad] _p: [u8; 2],
//!         #[opaque] #[probe = 0x0506_0708] generation: u32,
//!     }
//! }
//! ```
//!
//! Probe values with a zero byte are rejected (`1.0f32` is `0x3F800000`):
//! ```compile_fail
//! # mod foreign {
//! #     #[repr(C)] #[derive(Clone, Copy)] pub struct Vec3 { pub x: f32, pub y: f32, pub z: f32 }
//! #     impl Vec3 { pub const fn new(x: f32, y: f32, z: f32) -> Self { Self { x, y, z } } }
//! # }
//! # use bevy_mod_scripting_ffi::unsafe_c_overlay;
//! unsafe_c_overlay! {
//!     #[probe(foreign::Vec3::new(1.0, 2.2, 3.3))]
//!     foreign::Vec3 as Vec3C {
//!         #[probe = 1.0] x: f32,
//!         #[probe = 2.2] y: f32,
//!         #[probe = 3.3] z: f32,
//!     }
//! }
//! ```
//!
//! Fields must be C scalars or overlays:
//! ```compile_fail
//! # mod foreign {
//! #     #[derive(Clone)] pub struct Named { pub name: String }
//! #     impl Named { pub const fn new() -> Self { Self { name: String::new() } } }
//! # }
//! # use bevy_mod_scripting_ffi::unsafe_c_overlay;
//! unsafe_c_overlay! {
//!     #[probe(foreign::Named::new())]
//!     foreign::Named as NamedC {
//!         #[probe = _] name: String,
//!     }
//! }
//! ```

// lets `unsafe_c_overlay!` output (which names `::bevy_mod_scripting_ffi`) work inside this crate
extern crate self as bevy_mod_scripting_ffi;

mod cdef;
mod impls;
mod info;
pub mod layout;

pub use bevy_mod_scripting_derive::unsafe_c_overlay;
pub use cdef::{CDecl, CNameConflict, c_header, cdef, declarations};
pub use info::{
    OverlayField, OverlayInfo, OverlayVariant, ReflectFfiField, overlay_info,
    register_overlay_type_data,
};

/// Helpers used by `unsafe_c_overlay!` output.
#[doc(hidden)]
pub mod __private {
    pub use crate::layout::{EnumLayout, Expected, Field, Layout, Probe, Variant, VariantProbe};
    pub use crate::{Tag, TagWidth};
    pub use const_format::concatcp;
    pub use core::mem::{ManuallyDrop, MaybeUninit, align_of, offset_of, size_of};

    /// The first `size_of::<O>()` bytes of `value`, read as an `O` (an enum tag).
    ///
    /// # Safety
    /// They lie inside `value`, are initialized, and are a valid `O`.
    pub const unsafe fn read_prefix<T, O: Copy>(value: &T) -> O {
        // SAFETY: promised by the caller
        unsafe { read_at(value, 0) }
    }

    /// The `size_of::<O>()` bytes of `value` at `offset`, read as an `O` (an enum tag, after pads for a niche).
    ///
    /// # Safety
    /// They lie inside `value`, are initialized, and are a valid `O`.
    pub const unsafe fn read_at<T, O: Copy>(value: &T, offset: usize) -> O {
        // SAFETY: promised by the caller, unaligned because tags are declared as bytes
        unsafe {
            (value as *const T)
                .cast::<u8>()
                .add(offset)
                .cast::<O>()
                .read_unaligned()
        }
    }

    /// ` const ` before a C field whose type is [`FfiField::C_READ_ONLY`](crate::FfiField::C_READ_ONLY), else ` `.
    pub const fn c_qualifier(read_only: bool) -> &'static str {
        if read_only { " const " } else { " " }
    }

    const PAD_TYPE: &str = " const uint8_t ";

    /// The length of [`pad_decl`].
    pub const fn pad_decl_len(name: &str, len: usize) -> usize {
        if len == 0 {
            return 0;
        }
        let (mut n, mut i) = (PAD_TYPE.len() + 1, 0);
        while i < len {
            n += name.len() + 1 + digits(i) + if i > 0 { 2 } else { 0 };
            i += 1;
        }
        n
    }

    /// A pad of `len` bytes as C scalars, ` const uint8_t name_0, name_1;` (empty for `len == 0`). Scalars, because
    /// LuaJIT doesn't bounds-check arrays, and `const` because pads are never written.
    pub const fn pad_decl<const L: usize>(name: &str, len: usize) -> [u8; L] {
        let mut out = [0u8; L];
        if len == 0 {
            return out;
        }
        let (mut at, mut i) = (push(&mut out, 0, PAD_TYPE.as_bytes()), 0);
        while i < len {
            if i > 0 {
                at = push(&mut out, at, b", ");
            }
            at = push(&mut out, at, name.as_bytes());
            at = push(&mut out, at, b"_");
            let mut digit = digits(i);
            while digit > 0 {
                digit -= 1;
                out[at] = b'0' + ((i / 10usize.pow(digit as u32)) % 10) as u8;
                at += 1;
            }
            i += 1;
        }
        push(&mut out, at, b";");
        out
    }

    const fn digits(mut n: usize) -> usize {
        let mut d = 1;
        while n >= 10 {
            n /= 10;
            d += 1;
        }
        d
    }

    const fn push(out: &mut [u8], at: usize, bytes: &[u8]) -> usize {
        let mut i = 0;
        while i < bytes.len() {
            out[at + i] = bytes[i];
            i += 1;
        }
        at + bytes.len()
    }

    /// The bytes of `value`, possibly uninitialized.
    pub const fn bytes<T>(value: &T) -> &[MaybeUninit<u8>] {
        // SAFETY: any initialized `T` is readable as `size_of::<T>()` possibly-uninitialized bytes
        unsafe {
            core::slice::from_raw_parts(
                (value as *const T).cast::<MaybeUninit<u8>>(),
                size_of::<T>(),
            )
        }
    }
}

/// A type usable as an overlay field: a C scalar, or a foreign type with a generated overlay.
///
/// # Safety
/// `Overlay` is a `#[repr(C)]` mirror of `Self` with the same size and alignment, and `ALWAYS_INITIALIZED_MASK` has one entry per byte,
/// `true` only where every value of `Self` has an initialized byte (for enums: the tag), and `C_DECL` declares `Overlay`
/// in C. Every `Self` is a valid `Overlay`. An `Overlay` is a valid `Self` if it was written through its fields' types
/// (C and LuaJIT normalize `bool`s), and for enum overlays only if its tag is one of the `TAG_*` and the active
/// variant's fields are all initialized. `NICHE_FREE` is `true` only if every bit pattern of the initialized bytes is a
/// valid `Self`, and `C_READ_ONLY` is `true` if a C write through the field type can make an invalid `Self`.
/// `VARIANTS` lists every variant of an enum overlay, with exactly its tag and initialized bytes.
/// Implemented here for scalars and by `unsafe_c_overlay!`.
pub unsafe trait FfiField {
    /// The `#[repr(C)]` mirror (`Self` for scalars).
    type Overlay: Copy;
    /// Per-byte initialized mask, `false` over padding.
    const ALWAYS_INITIALIZED_MASK: &'static [bool];
    /// Every bit pattern of the initialized bytes is a valid value. Required of enum payload fields: the compiler
    /// can't keep the tag in them, and a payload is valid whatever bytes a write left in it (inactive variants share
    /// bytes, and a new payload is written before its tag).
    const NICHE_FREE: bool;
    /// The C declaration of `Overlay`.
    const C_DECL: CDecl;
    /// For enum overlays, every variant's tag and initialized bytes, so an enum field of another overlay is probed by
    /// its probed variant. Empty otherwise.
    const VARIANTS: &'static [layout::VariantBytes] = &[];
    /// A C write through the field's type can make an invalid value (a zero `NonZeroU32`) or break the type's
    /// invariants (a `#[read_only]` overlay, e.g. `Dir3` must stay unit length), so its C fields are `const`.
    const C_READ_ONLY: bool = false;
    /// For struct overlays, the fields scripts can name, in order: not pads, not `#[opaque]` fields. Empty otherwise,
    /// and for structs made only of opaque fields (copied whole, like `Entity`).
    const FIELDS: &'static [OverlayField] = &[];
    /// For enum overlays, every variant in declaration order, with the fields scripts can name. Empty otherwise.
    const OVERLAY_VARIANTS: &'static [OverlayVariant] = &[];
}

macro_rules! impl_scalar_field {
    ($($ty:ty => $c:literal, $niche_free:literal, $read_only:literal);*) => {$(
        // SAFETY: C scalars have no padding, every byte is initialized
        unsafe impl FfiField for $ty {
            type Overlay = $ty;
            const ALWAYS_INITIALIZED_MASK: &'static [bool] = &[true; size_of::<$ty>()];
            const NICHE_FREE: bool = $niche_free;
            const C_DECL: CDecl = CDecl { name: $c, cdef: "", header: "", deps: &[] };
            const C_READ_ONLY: bool = $read_only;
        }
    )*};
}

impl_scalar_field!(
    u8 => "uint8_t", true, false; u16 => "uint16_t", true, false; u32 => "uint32_t", true, false;
    u64 => "uint64_t", true, false;
    i8 => "int8_t", true, false; i16 => "int16_t", true, false; i32 => "int32_t", true, false;
    i64 => "int64_t", true, false;
    f32 => "float", true, false; f64 => "double", true, false;
    // Rust guarantees `usize` is pointer sized, and `bool` is ABI compatible with C's `_Bool` (1 byte, 0 or 1).
    // C and LuaJIT convert every value stored through a `bool` field to 0 or 1, so typed writes stay valid
    usize => "uintptr_t", true, false; isize => "intptr_t", true, false; bool => "bool", false, false
);

// `NonZero*` has the layout of its integer (Rust guarantees it), and 0 is invalid: `const` in C
impl_scalar_field!(
    core::num::NonZeroU8 => "uint8_t", false, true; core::num::NonZeroU16 => "uint16_t", false, true;
    core::num::NonZeroU32 => "uint32_t", false, true; core::num::NonZeroU64 => "uint64_t", false, true;
    core::num::NonZeroI8 => "int8_t", false, true; core::num::NonZeroI16 => "int16_t", false, true;
    core::num::NonZeroI32 => "int32_t", false, true; core::num::NonZeroI64 => "int64_t", false, true;
    core::num::NonZeroUsize => "uintptr_t", false, true; core::num::NonZeroIsize => "intptr_t", false, true
);

/// The C integer for an enum tag of `N` bytes, see [`TagWidth`].
pub struct Tag<const N: usize>;

/// Enum tags are C integers of 1, 2, 4 or 8 bytes, or a pair of `uint64_t` for 16 (rustc widens the tag up to the
/// payload's alignment, `Option<glam::Vec4>` has a 16-byte tag on SIMD backends).
#[diagnostic::on_unimplemented(message = "enum tags are 1, 2, 4, 8 or 16 bytes, not {Self}")]
pub trait TagWidth {
    /// The Rust integer of the tag.
    type Int: Copy;
    /// Its C name.
    const C_NAME: &'static str;
    /// Its C declaration, a dependency of the enum overlay (empty for C integers).
    const C_DECL: CDecl;
}

macro_rules! impl_tag_width {
    ($($n:literal => $int:ty, $c:literal);*) => {$(
        impl TagWidth for Tag<$n> {
            type Int = $int;
            const C_NAME: &'static str = $c;
            const C_DECL: CDecl = CDecl { name: $c, cdef: "", header: "", deps: &[] };
        }
    )*};
}

impl_tag_width!(1 => u8, "uint8_t"; 2 => u16, "uint16_t"; 4 => u32, "uint32_t"; 8 => u64, "uint64_t");

/// A 16-byte tag: `w0` and `w1` are its two 8-byte words in memory order. Rust reads it as a `u128`, aligned by the
/// enum overlay (C has no portable 128-bit integer).
impl TagWidth for Tag<16> {
    type Int = u128;
    const C_NAME: &'static str = "BmsTag128";
    const C_DECL: CDecl = CDecl {
        name: "BmsTag128",
        cdef: "typedef struct BmsTag128 { uint64_t w0; uint64_t w1; } BmsTag128;\n",
        header: "typedef struct BmsTag128 { uint64_t w0; uint64_t w1; } BmsTag128;\n\
                 _Static_assert(sizeof(BmsTag128) == 16, \"BmsTag128 size\");\n",
        deps: &[],
    };
}
