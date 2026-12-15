//! An overlay's layout as declared in `unsafe_c_overlay!`, and the const checks against the real type.
//!
//! The macro only fills in a [`Layout`] and the probes, everything here runs at compile time.

use core::mem::MaybeUninit;

use const_panic::concat_panic;

use crate::FfiField;

/// An overlay as declared: its fields and pads in order, and the sizes it must match.
pub struct Layout<'a> {
    /// The overlay's Rust name, for errors
    pub overlay: &'static str,
    /// The real type's name as written, for errors
    pub target: &'static str,
    /// `size_of` the real type
    pub size_of_target: usize,
    /// `align_of` the real type
    pub align_of_target: usize,
    /// `size_of` the generated overlay struct
    pub size_of_overlay: usize,
    /// `align_of` the generated overlay struct
    pub align_of_overlay: usize,
    /// The fields must cover the whole type (structs), or may end before it (enum variants, whose tail can be another
    /// variant's payload)
    pub exact: bool,
    /// In declaration order
    pub fields: &'a [Field],
}

/// A field or pad of a [`Layout`].
pub struct Field {
    /// As declared
    pub name: &'static str,
    /// What it holds
    pub kind: FieldKind,
}

/// See [`Field`].
pub enum FieldKind {
    /// `#[pad] name: [u8; pad_len]`, never read
    Pad(usize),
    /// A field of a [`FfiField`] type.
    Data {
        /// `size_of` its overlay
        size_of_overlay: usize,
        /// `align_of` its overlay
        align_of_overlay: usize,
        /// Its [`FfiField::ALWAYS_INITIALIZED_MASK`]
        always_initialized_mask: &'static [bool],
        /// `offset_of!` it in the generated overlay struct
        offset_in_overlay: usize,
        /// Its [`FfiField::NICHE_FREE`]
        niche_free: bool,
        /// Its [`FfiField::VARIANTS`]
        variants: &'static [VariantBytes],
        /// `#[opaque]`: a private field, its name and type aren't checked against the real type (only its bytes, by
        /// the probes)
        opaque: bool,
        /// `const` in C: its type is [`FfiField::C_READ_ONLY`], or the overlay is `#[read_only]`
        c_read_only: bool,
    },
}

impl Field {
    /// A field of type `T`, at `offset_in_overlay` in the generated overlay struct.
    pub const fn data<T: FfiField>(name: &'static str, offset_in_overlay: usize) -> Self {
        Self {
            name,
            kind: FieldKind::Data {
                size_of_overlay: size_of::<T::Overlay>(),
                align_of_overlay: align_of::<T::Overlay>(),
                always_initialized_mask: T::ALWAYS_INITIALIZED_MASK,
                offset_in_overlay,
                niche_free: T::NICHE_FREE,
                variants: T::VARIANTS,
                opaque: false,
                c_read_only: T::C_READ_ONLY,
            },
        }
    }

    /// Marks a [`Field::data`] `#[opaque]`.
    pub const fn opaque(mut self) -> Self {
        if let FieldKind::Data { opaque, .. } = &mut self.kind {
            *opaque = true;
        }
        self
    }

    /// Marks a [`Field::data`] `const` in C, as every field of a `#[read_only]` overlay is.
    pub const fn c_read_only(mut self) -> Self {
        if let FieldKind::Data { c_read_only, .. } = &mut self.kind {
            *c_read_only = true;
        }
        self
    }

    /// `#[pad] name: [u8; pad_len]`.
    pub const fn pad(name: &'static str, pad_len: usize) -> Self {
        Self {
            name,
            kind: FieldKind::Pad(pad_len),
        }
    }
}

/// A field's expected value in a [`Probe`].
pub struct Expected<'a> {
    /// The bytes of the value
    pub bytes: &'a [MaybeUninit<u8>],
    /// The value as written, for errors
    pub text: &'static str,
}

/// One `#[probe(..)]`: the bytes of the constructed value, and what each field should hold.
pub struct Probe<'a> {
    /// The bytes of the real type's value
    pub image: &'a [MaybeUninit<u8>],
    /// One per [`Layout::fields`], `None` for pads and fields not probed (`_`)
    pub expected: &'a [Option<Expected<'a>>],
}

impl Layout<'_> {
    /// The bytes of the real type the declared fields initialize. `N` is the real type's size.
    ///
    /// ```text
    /// Foo { a: u8, #[pad] _p0: [u8; 3], b: u32 }
    /// byte   0  1  2  3  4  5  6  7
    ///        a  _p0_____  b_________
    /// mask   T  F  F  F   T  T  T  T
    /// ```
    pub const fn always_initialized_mask<const N: usize>(&self) -> [bool; N] {
        self.mask_where::<N>(None)
    }

    /// Checks the declared layout against the real type, then each probe. `N` is the real type's size.
    ///
    /// Each probe is a real value (`image`) with known field values (`expected`). Every declared field's value must be
    /// in the image at the field's overlay offset (stored), have no zero bytes (non-zero, else any zeroed memory
    /// matches), and occur only once in the image (unique, else swapped equal fields would match too):
    ///
    /// ```text
    /// #[probe(Vec3::new(1.1, 2.2, 3.3))]
    /// image     cd cc 8c 3f | cd cc 0c 40 | 33 33 53 40
    /// declared  x @0          y @4          z @8
    /// y = 2.2   ..........    cd cc 0c 40   stored ✓, no zero byte ✓, found once ✓
    ///
    /// declared  y @0, x @4 (swapped): image @0 is 1.1, not 2.2 → "probe failed: `Vec3C::y` expected `2.2`"
    /// #[probe(Vec3::new(1.1, 1.1, 3.3))]: 1.1 occurs at 0 and 4 → "also occurs elsewhere in the probe"
    /// ```
    ///
    /// With several probes (a `bool` has one non-zero value), each byte must be non-zero in at least one probe and
    /// each value unique in at least one.
    ///
    /// Panics at compile time with what is wrong.
    #[track_caller]
    pub const fn check<const N: usize>(&self, probes: &[Probe]) {
        self.check_layout();
        let has_many_probes = probes.len() > 1;

        // every probed byte is non-zero in at least one probe; an enum field's tag bytes are the compiler's, not the
        // probe's, and may be zero
        let mut field_idx = 0;
        while field_idx < self.fields.len() {
            let field = &self.fields[field_idx];
            if let FieldKind::Data {
                size_of_overlay, ..
            } = field.kind
            {
                let (mut field_byte, mut all_nonzero, mut field_probed) = (0, true, false);
                while field_byte < size_of_overlay {
                    let (mut probe_idx, mut probed_somewhere, mut nonzero_somewhere) =
                        (0, false, false);
                    while probe_idx < probes.len() {
                        if let Some(expected) = &probes[probe_idx].expected[field_idx] {
                            field_probed = true;
                            let (expected_mask, tag_offset, tag_len) =
                                expected_mask(&field.kind, expected);
                            let in_tag =
                                field_byte >= tag_offset && field_byte < tag_offset + tag_len;
                            if !in_tag && expected_mask[field_byte] {
                                probed_somewhere = true;
                                // SAFETY: `expected_mask` marks the bytes the value initializes
                                nonzero_somewhere |=
                                    unsafe { expected.bytes[field_byte].assume_init() } != 0;
                            }
                        }
                        probe_idx += 1;
                    }
                    all_nonzero &= !probed_somewhere || nonzero_somewhere;
                    field_byte += 1;
                }
                if field_probed && !all_nonzero {
                    let name = field.name;
                    if has_many_probes {
                        concat_panic!(
                            "probe values for `",
                            display: name,
                            "` have a byte that is zero in every probe, make every byte non-zero in at least one"
                        );
                    } else {
                        concat_panic!(
                            "probe value for `",
                            display: name,
                            "` has a zero byte, use a value with every byte non-zero"
                        );
                    }
                }
            }
            field_idx += 1;
        }

        // each probe stored the expected values
        let mut probe_idx = 0;
        while probe_idx < probes.len() {
            let probe = &probes[probe_idx];
            let mut field_idx = 0;
            while field_idx < self.fields.len() {
                let field = &self.fields[field_idx];
                if let (
                    FieldKind::Data {
                        offset_in_overlay, ..
                    },
                    Some(expected),
                ) = (&field.kind, &probe.expected[field_idx])
                    && !masked_eq(
                        probe.image,
                        *offset_in_overlay,
                        expected.bytes,
                        expected_mask(&field.kind, expected).0,
                    )
                {
                    let (overlay, name, text) = (self.overlay, field.name, expected.text);
                    if has_many_probes {
                        concat_panic!(
                            "probe failed: `", display: overlay, "::", display: name, "` expected `",
                            display: text, "` in probe ", probe_idx
                        );
                    } else {
                        concat_panic!(
                            "probe failed: `", display: overlay, "::", display: name, "` expected `",
                            display: text, "`"
                        );
                    }
                }
                field_idx += 1;
            }
            probe_idx += 1;
        }

        // each probed value occurs once in at least one probe, which pins the field's offset: the value can't be
        // another field's bytes read at the wrong place. Fields not probed in a probe (`_`) hold unknown bytes and are
        // left out of its image.
        let mut field_idx = 0;
        while field_idx < self.fields.len() {
            let field = &self.fields[field_idx];
            if let FieldKind::Data { .. } = field.kind {
                let (mut probe_idx, mut field_probed, mut unique_somewhere) = (0, false, false);
                while probe_idx < probes.len() {
                    let probe = &probes[probe_idx];
                    if let Some(expected) = &probe.expected[field_idx] {
                        field_probed = true;
                        let image_mask = self.mask_where::<N>(Some(probe));
                        let expected_mask = expected_mask(&field.kind, expected).0;
                        unique_somewhere |=
                            occurrences(probe.image, &image_mask, expected.bytes, expected_mask)
                                == 1;
                    }
                    probe_idx += 1;
                }
                if field_probed && !unique_somewhere {
                    let name = field.name;
                    if has_many_probes {
                        concat_panic!(
                            "probe values for `",
                            display: name,
                            "` also occur elsewhere in every probe, make its bytes unique in at least one"
                        );
                    } else {
                        concat_panic!(
                            "probe value for `",
                            display: name,
                            "` also occurs elsewhere in the probe, use a value whose bytes appear nowhere else"
                        );
                    }
                }
            }
            field_idx += 1;
        }
    }

    /// Fields are aligned and at their struct offsets, and add up to the real type.
    ///
    /// A cursor walks the declaration, pads advancing it by their length and fields by their size:
    ///
    /// ```text
    /// NarrowTag::A { #[pad] _p0: [u8; 3], _0: u32 }, after the 1-byte tag pad
    /// _tag → 1 │ _p0 → 4 │ _0: 4 % 4 == 0 ✓, offset_in_overlay 4 == 4 ✓ → 8
    /// without _p0:   _0: 1 % 4 != 0 → "`_0` is misaligned, declare the padding before it with `#[pad]`"
    /// ```
    #[track_caller]
    const fn check_layout(&self) {
        let (overlay, target) = (self.overlay, self.target);
        let (mut field_idx, mut declared_offset) = (0, 0);
        while field_idx < self.fields.len() {
            let field = &self.fields[field_idx];
            match field.kind {
                FieldKind::Pad(pad_len) => declared_offset += pad_len,
                FieldKind::Data {
                    size_of_overlay,
                    align_of_overlay,
                    offset_in_overlay,
                    ..
                } => {
                    let name = field.name;
                    if declared_offset % align_of_overlay != 0 {
                        concat_panic!(
                            "`", display: overlay, "::", display: name,
                            "` is misaligned, declare the padding before it with `#[pad]`"
                        );
                    }
                    // aligned fields of a `#[repr(C)]` struct get no padding between them, so this always holds
                    if declared_offset != offset_in_overlay {
                        concat_panic!(
                            "`", display: overlay, "::", display: name, "` is at offset ", offset_in_overlay,
                            " in the overlay struct, but the declaration puts it at ", declared_offset
                        );
                    }
                    declared_offset += size_of_overlay;
                }
            }
            field_idx += 1;
        }
        if !self.exact {
            if declared_offset > self.size_of_target || self.size_of_overlay > self.size_of_target {
                concat_panic!(
                    "the fields and pads of `", display: overlay, "` don't fit in `", display: target, "`"
                );
            }
            if self.align_of_overlay > self.align_of_target {
                concat_panic!(
                    "`", display: overlay, "` is more aligned than `", display: target, "`"
                );
            }
            return;
        }
        if declared_offset != self.size_of_target || self.size_of_overlay != self.size_of_target {
            concat_panic!(
                "the fields and pads of `", display: overlay, "` don't add up to the size of `",
                display: target, "`"
            );
        }
        if self.align_of_overlay != self.align_of_target {
            concat_panic!(
                "`", display: overlay, "` has a different alignment than `", display: target, "`"
            );
        }
    }

    /// The initialized bytes of the declared fields. With a `probe`, only the fields it expects a value for, each with
    /// the bytes its value initializes (an enum field's probed variant).
    ///
    /// ```text
    /// Holder { shape: Shape, x: u32 }, probed with #[probe = Shape::Circle(1.1)] shape, #[probe = _] x
    /// byte          0  1  2  3 | 4  5  6  7 | 8  9 10 11 | 12 13 14 15
    ///               shape tag    Circle._0    (Rect.h)     x
    /// None          T  T  T  T   F  F  F  F   F  F  F  F   T  T  T  T     every value: shape's tag, x
    /// Some(probe)   T  T  T  T   T  T  T  T   F  F  F  F   F  F  F  F     Circle's bytes, x left out (`_`)
    /// ```
    const fn mask_where<const N: usize>(&self, probe: Option<&Probe>) -> [bool; N] {
        let mut out = [false; N];
        let (mut field_idx, mut declared_offset) = (0, 0);
        while field_idx < self.fields.len() {
            let field = &self.fields[field_idx];
            match field.kind {
                FieldKind::Pad(pad_len) => declared_offset += pad_len,
                FieldKind::Data {
                    size_of_overlay,
                    always_initialized_mask,
                    ..
                } => {
                    let field_mask = match probe {
                        Some(probe) => match &probe.expected[field_idx] {
                            Some(expected) => expected_mask(&field.kind, expected).0,
                            None => &[],
                        },
                        None => always_initialized_mask,
                    };
                    let mut field_byte = 0;
                    // bytes past the end are dropped, an overlay too big for its type fails `check_layout`
                    while field_byte < field_mask.len() && declared_offset + field_byte < N {
                        out[declared_offset + field_byte] = field_mask[field_byte];
                        field_byte += 1;
                    }
                    declared_offset += size_of_overlay;
                }
            }
            field_idx += 1;
        }
        out
    }
}

/// An enum overlay as declared: a tag at offset 0, and per variant a payload that starts after it. A niche enum has
/// one `#[untagged]` variant instead, whose fields hold the tag bytes (possibly after pads): the other variants are
/// invalid values of them.
///
/// The C type is a union of the tag and one struct per data variant, each starting with the tag:
/// `union { const uint8_t tag; struct { const uint8_t _tag; float _0; } Some; }`, or for a niche enum
/// `union { const uint32_t tag; struct { const uint32_t _0; } Some; }` (`Option<NonZeroU32>`, `TAG_None` = 0).
pub struct EnumLayout<'a> {
    /// The overlay's Rust name, for errors
    pub overlay: &'static str,
    /// The real type's name as written, for errors
    pub target: &'static str,
    /// `size_of` the real type
    pub size_of_target: usize,
    /// `align_of` the real type
    pub align_of_target: usize,
    /// `size_of` the generated overlay union
    pub size_of_overlay: usize,
    /// `align_of` the generated overlay union
    pub align_of_overlay: usize,
    /// The `#[tag]` width in bytes
    pub tag_len: usize,
    /// The bytes of the pads before the tag, only with an `#[untagged]` variant
    pub tag_offset: usize,
    /// The index of the `#[untagged]` variant of a niche enum
    pub untagged: Option<usize>,
    /// Every variant, in declaration order
    pub variants: &'a [Variant<'a>],
}

/// A variant of an [`EnumLayout`]: its payload, starting with a pad over the tag, possibly shorter than the type.
pub struct Variant<'a> {
    /// As declared
    pub name: &'static str,
    /// The payload, `exact: false`
    pub layout: Layout<'a>,
}

/// The checked layout of any [`FfiField`] type, see [`FfiField::LAYOUT`]. Field offsets in the overlay are offsets in
/// the real type, which the checks prove.
pub enum OverlayLayout<'a> {
    /// A C scalar, no fields
    Scalar,
    /// A struct overlay
    Struct(Layout<'a>),
    /// An enum overlay, variants in declaration order (as [`FfiField::VARIANTS`]), which can differ from the Rust order
    Enum(EnumLayout<'a>),
}

/// A value of one variant, for [`EnumLayout::check`].
pub struct VariantProbe<'a> {
    /// Which variant the value is, as the generated `match` sees it
    pub variant: usize,
    /// Its bytes and payload values
    pub probe: Probe<'a>,
}

impl EnumLayout<'_> {
    /// The bytes initialized in every variant: the tag. `N` is the real type's size.
    ///
    /// ```text
    /// Shape { Circle(f32), Rect { w: f32, h: f32 }, Empty }, #[tag] tag: [u8; 4]
    /// byte   0  1  2  3 | 4  5  6  7 | 8  9 10 11
    /// mask   T  T  T  T   F  F  F  F   F  F  F  F     payload bytes depend on the variant
    /// ```
    pub const fn always_initialized_mask<const N: usize>(&self) -> [bool; N] {
        self.with_tag(&[false; N])
    }

    /// `mask` with the tag bytes set.
    const fn with_tag<const N: usize>(&self, mask: &[bool; N]) -> [bool; N] {
        let mut out = *mask;
        let mut tag_byte = self.tag_offset;
        while tag_byte < self.tag_offset + self.tag_len && tag_byte < N {
            out[tag_byte] = true;
            tag_byte += 1;
        }
        out
    }

    /// The bytes variant `variant_idx` initializes: the tag and its declared fields. `N` is the real type's size.
    ///
    /// ```text
    /// byte     0  1  2  3 | 4  5  6  7 | 8  9 10 11
    /// Circle   T  T  T  T   T  T  T  T   F  F  F  F     tag, _0
    /// Rect     T  T  T  T   T  T  T  T   T  T  T  T     tag, w, h
    /// Empty    T  T  T  T   F  F  F  F   F  F  F  F     tag
    /// ```
    pub const fn variant_mask<const N: usize>(&self, variant_idx: usize) -> [bool; N] {
        self.with_tag(&self.variants[variant_idx].layout.mask_where::<N>(None))
    }

    /// Variant `variant_idx` as a writer outside Rust leaves it: the tag and the declared fields from its probe
    /// `image`, `fill` in every other byte (pads, undeclared tail, padding inside fields). Reading this back as the
    /// real type and finding variant `variant_idx`, with `fill` 0x00 and 0xFF, proves the declared tag is the whole
    /// tag: an undeclared tag byte reads as two different values, and a variant has one tag. One fill isn't enough
    /// when the real byte equals it in every variant (0xFF for negative discriminants). `N` is the real type's size.
    ///
    /// ```text
    /// Wide { N, S(u32) }, whose real tag is 4 bytes, declared wrongly as #[tag] tag: [u8; 1]
    /// image of S(0x11223344)   01 00 00 00 | 44 33 22 11
    /// declared                 tag           _0
    /// poisoned                 01 FF FF FF | 44 33 22 11
    /// read back as Wide        tag 0xFFFFFF01 is no variant → "enum value has invalid tag: 0xffffff01"
    ///
    /// declared as #[tag] tag: [u8; 4], poisoned equals the image and reads back as S ✓
    ///
    /// NegativeTag (repr(i32): A(u32) = -1, B = -2), declared as #[tag] tag: [u8; 1]
    /// image of B               FE FF FF FF
    /// fill 0xFF                FE FF FF FF   reads back as B, the undeclared bytes happen to be right
    /// fill 0x00                FE 00 00 00   tag 0x000000FE is no variant → "enum value has invalid tag"
    /// ```
    pub const fn poisoned<const N: usize>(
        &self,
        variant_idx: usize,
        image: &[MaybeUninit<u8>],
        fill: u8,
    ) -> [MaybeUninit<u8>; N] {
        let mut out = [MaybeUninit::new(fill); N];
        let mut tag_byte = self.tag_offset;
        while tag_byte < self.tag_offset + self.tag_len {
            out[tag_byte] = image[tag_byte];
            tag_byte += 1;
        }
        let fields = self.variants[variant_idx].layout.fields;
        let (mut field_idx, mut declared_offset) = (0, 0);
        while field_idx < fields.len() {
            match fields[field_idx].kind {
                FieldKind::Pad(pad_len) => declared_offset += pad_len,
                FieldKind::Data {
                    size_of_overlay,
                    always_initialized_mask,
                    ..
                } => {
                    let mut field_byte = 0;
                    while field_byte < always_initialized_mask.len() {
                        if always_initialized_mask[field_byte] {
                            out[declared_offset + field_byte] = image[declared_offset + field_byte];
                        }
                        field_byte += 1;
                    }
                    declared_offset += size_of_overlay;
                }
            }
            field_idx += 1;
        }
        out
    }

    /// Checks the overlay against the real type, then each variant's payload against its probe (one per variant, in
    /// order), and that the tags tell the variants apart. `N` is the real type's size.
    ///
    /// Each variant's payload is checked as a [`Layout`] starting with a pad over the tag, so [`Layout::check`] only
    /// sees the fields; the tag bytes are checked here:
    ///
    /// ```text
    /// tag over padding: NarrowTag (repr(u8): A(u32), B) declared as #[tag] tag: [u8; 4]
    ///   image of A   00 ?? ?? ?? | 44 33 22 11      ?? = padding, uninitialized
    ///   every tag byte is read → const eval: "memory is uninitialized"
    ///
    /// tags must differ: HighTag (repr(u16): A(u16) = 0x100, B(u16) = 0x200) declared as #[tag] tag: [u8; 1]
    ///   A   00 01 ..
    ///   B   00 02 ..   byte 0 equal → "have the same tag bytes, declare the whole tag with `#[tag]`"
    /// ```
    ///
    /// A tag too narrow whose bytes happen to differ is caught by [`EnumLayout::poisoned`].
    ///
    /// Panics at compile time with what is wrong.
    #[track_caller]
    pub const fn check<const N: usize>(&self, probes: &[VariantProbe]) {
        let (overlay, target) = (self.overlay, self.target);
        // first, as a niche usually also changes the size: the compiler keeps the tag inside the payload instead of in
        // the declared tag bytes. The `#[untagged]` variant is where a niche enum keeps it, declared.
        let mut variant_idx = 0;
        while variant_idx < self.variants.len() {
            let variant = &self.variants[variant_idx];
            let fields = variant.layout.fields;
            let mut field_idx = 0;
            while field_idx < fields.len() && !self.is_untagged(variant_idx) {
                if let FieldKind::Data {
                    niche_free: false, ..
                } = fields[field_idx].kind
                {
                    let (variant_name, field_name) = (variant.name, fields[field_idx].name);
                    concat_panic!(
                        "`", display: overlay, "::", display: variant_name, "::", display: field_name,
                        "` has invalid bit patterns (e.g. a `bool` or an enum), enum payloads must be niche-free"
                    );
                }
                field_idx += 1;
            }
            variant_idx += 1;
        }
        if self.size_of_overlay != self.size_of_target {
            concat_panic!(
                "`", display: overlay, "` has a different size than `", display: target, "`"
            );
        }
        if self.align_of_overlay != self.align_of_target {
            concat_panic!(
                "`", display: overlay, "` has a different alignment than `", display: target, "`"
            );
        }
        // a niche enum's tag is bytes of the `#[untagged]` variant's fields, so C reads them in every variant
        if let Some(untagged_idx) = self.untagged {
            let fields_mask = self.variants[untagged_idx].layout.mask_where::<N>(None);
            let mut tag_byte = self.tag_offset;
            while tag_byte < self.tag_offset + self.tag_len {
                if tag_byte >= N || !fields_mask[tag_byte] {
                    let untagged_name = self.variants[untagged_idx].name;
                    concat_panic!(
                        "the tag of `", display: overlay, "` must lie inside the fields of `", display: overlay,
                        "::", display: untagged_name, "`, the `#[untagged]` variant holding it"
                    );
                }
                tag_byte += 1;
            }
        }
        let mut variant_idx = 0;
        while variant_idx < self.variants.len() {
            let (variant, variant_probe) = (&self.variants[variant_idx], &probes[variant_idx]);
            let variant_name = variant.name;
            if variant_probe.variant != variant_idx {
                concat_panic!(
                    "the probe of `", display: overlay, "::", display: variant_name, "` is another variant"
                );
            }
            // every tag byte is read: const eval rejects reading padding, so a tag over padding fails here
            let (image, mut tag_byte) = (variant_probe.probe.image, self.tag_offset);
            while tag_byte < self.tag_offset + self.tag_len {
                // SAFETY: not at runtime, const eval reports an uninitialized byte as an error
                let _ = unsafe { image[tag_byte].assume_init() };
                tag_byte += 1;
            }
            variant
                .layout
                .check::<N>(core::slice::from_ref(&variant_probe.probe));
            variant_idx += 1;
        }

        let mut first_idx = 0;
        while first_idx < self.variants.len() {
            let mut second_idx = first_idx + 1;
            while second_idx < self.variants.len() {
                // `TagWidth` keeps tags at 16 bytes or fewer
                let all_true = [true; 16];
                let tag_mask = all_true.split_at(self.tag_len).0;
                let (first_image, second_tag) = (
                    probes[first_idx].probe.image,
                    probes[second_idx].probe.image.split_at(self.tag_offset).1,
                );
                if masked_eq(first_image, self.tag_offset, second_tag, tag_mask) {
                    let (first, second) = (
                        self.variants[first_idx].name,
                        self.variants[second_idx].name,
                    );
                    concat_panic!(
                        "`", display: overlay, "::", display: first, "` and `", display: overlay, "::",
                        display: second, "` have the same tag bytes, declare the whole tag with `#[tag]`"
                    );
                }
                second_idx += 1;
            }
            first_idx += 1;
        }
    }

    /// Whether `variant_idx` is the `#[untagged]` variant.
    const fn is_untagged(&self, variant_idx: usize) -> bool {
        matches!(self.untagged, Some(untagged_idx) if untagged_idx == variant_idx)
    }
}

/// One variant of an enum overlay, for probing enum fields of other overlays: see [`FfiField::VARIANTS`].
#[derive(Debug)]
pub struct VariantBytes {
    /// Its tag, as it is in memory, at `tag_offset`. Empty for the `#[untagged]` variant of a niche enum, which is
    /// every value whose tag bytes match no other variant's tag
    pub tag: &'static [u8],
    /// Where the tag starts, after the pads before it
    pub tag_offset: usize,
    /// The bytes it initializes: the tag and its declared fields
    pub initialized_mask: &'static [bool],
}

/// The bytes `expected` initializes in a field, and where its compiler-chosen tag is (offset, length): for an enum
/// field its variant's (see [`variant_of`]), else the field type's [`FfiField::ALWAYS_INITIALIZED_MASK`] and no tag.
///
/// ```text
/// y: f32 = 2.2                        cd cc 0c 40                            → [T; 4], no tag
/// shape: Shape = Rect { w: 1.1, h: 2.2 }
///   expected.bytes                    01 00 00 00 | cd cc 8c 3f | cd cc 0c 40
///   ALWAYS_INITIALIZED_MASK           T  T  T  T    F  F  F  F    F  F  F  F   tag only: w, h unchecked
///   Rect's initialized_mask           T  T  T  T    T  T  T  T    T  T  T  T   → this, tag (0, 4)
/// target: Option<Entity> = Some(..)   the untagged variant: its tag bytes are the probe's index, no tag
/// ```
///
/// The tag lets the non-zero rule skip bytes the compiler chose, which may contain zeros.
const fn expected_mask(kind: &FieldKind, expected: &Expected) -> (&'static [bool], usize, usize) {
    let FieldKind::Data {
        always_initialized_mask,
        variants,
        ..
    } = kind
    else {
        return (&[], 0, 0);
    };
    match variant_of(variants, expected.bytes) {
        Some(variant) => (
            variant.initialized_mask,
            variant.tag_offset,
            variant.tag.len(),
        ),
        None => (always_initialized_mask, 0, 0),
    }
}

/// Which variant a real enum value is, read from its bytes like C would: the one whose tag it has at the tag offset,
/// else the `#[untagged]` variant of a niche enum. `None` if `variants` is empty (not an enum). Panics if no variant
/// fits, which a real value of a checked enum can't do.
///
/// Struct overlays only see their fields as bytes and a [`FieldKind`], not the enum type, so they can't `match`. The
/// tag lookup is sound because the enum's own overlay proved its tags distinct and whole, and `variants` holds the
/// tags of real values from this build (`TAG_*`).
///
/// ```text
/// variants      Circle: 00 00 00 00   Rect: 01 00 00 00   Empty: 02 00 00 00
/// value         01 00 00 00 | cd cc 8c 3f | cd cc 0c 40
///               ^^^^^^^^^^^ starts with Rect's tag → Some(Rect)
///
/// Option<NonZeroU32>: None: 00 00 00 00, Some: untagged
/// value         07 00 00 00   no tag matches → Some(Some)
/// ```
const fn variant_of(
    variants: &'static [VariantBytes],
    value: &[MaybeUninit<u8>],
) -> Option<&'static VariantBytes> {
    if variants.is_empty() {
        return None;
    }
    let (mut variant_idx, mut untagged) = (0, None);
    while variant_idx < variants.len() {
        let variant = &variants[variant_idx];
        if variant.tag.is_empty() {
            untagged = Some(variant);
        } else {
            let (mut tag_byte, mut tag_matches) = (0, true);
            while tag_byte < variant.tag.len() && tag_matches {
                // SAFETY: every value of an enum initializes its tag
                tag_matches = unsafe { value[variant.tag_offset + tag_byte].assume_init() }
                    == variant.tag[tag_byte];
                tag_byte += 1;
            }
            if tag_matches {
                return Some(variant);
            }
        }
        variant_idx += 1;
    }
    if let Some(untagged) = untagged {
        return Some(untagged);
    }
    // `VARIANTS` lists every variant (exhaustive `match`) with the tag of a real value, so a real value matches one;
    // falling back to the tag-only mask instead would silently stop checking the payload
    concat_panic!("enum value matches no variant's tag: a bug in `unsafe_c_overlay!`")
}

/// `image[image_offset..]` starts with `value` on the bytes where `mask` is true; other bytes are never read.
///
/// ```text
/// Foo { a: u8, b: u32 } in FooPair { first: Foo, second: Foo }, comparing `second` at image_offset 8
/// image   .. .. .. .. .. .. .. .. | 11 ?? ?? ?? 44 33 22 11
/// value                             11 ?? ?? ?? 44 33 22 11
/// mask                              T  F  F  F  T  T  T  T     ?? (padding) never read → true
/// ```
const fn masked_eq(
    image: &[MaybeUninit<u8>],
    image_offset: usize,
    value: &[MaybeUninit<u8>],
    mask: &[bool],
) -> bool {
    let mut value_byte = 0;
    while value_byte < mask.len() {
        // SAFETY: `mask` marks initialized bytes, `check_layout` keeps fields inside the image
        if mask[value_byte]
            && unsafe {
                image[image_offset + value_byte].assume_init() != value[value_byte].assume_init()
            }
        {
            return false;
        }
        value_byte += 1;
    }
    true
}

/// The number of offsets of `image` at which `needle` occurs, comparing the bytes initialized in both.
///
/// ```text
/// image (Vec3::new(1.1, 1.1, 3.3))   cd cc 8c 3f | cd cc 8c 3f | 33 33 53 40
/// needle (1.1)                       cd cc 8c 3f   cd cc 8c 3f                → 2: x and y can't be told apart
/// ```
///
/// Every offset is tried, not only field offsets, so a value can't also match straddling two fields.
const fn occurrences(
    image: &[MaybeUninit<u8>],
    image_mask: &[bool],
    needle: &[MaybeUninit<u8>],
    needle_mask: &[bool],
) -> usize {
    let (mut count, mut image_offset) = (0, 0);
    while image_offset + needle.len() <= image.len() {
        let (mut needle_byte, mut matches) = (0, true);
        while needle_byte < needle.len() && matches {
            let image_byte = image_offset + needle_byte;
            // SAFETY: both masks mark initialized bytes
            matches = !needle_mask[needle_byte]
                || (image_mask[image_byte]
                    && unsafe {
                        image[image_byte].assume_init() == needle[needle_byte].assume_init()
                    });
            needle_byte += 1;
        }
        if matches {
            count += 1;
        }
        image_offset += 1;
    }
    count
}
