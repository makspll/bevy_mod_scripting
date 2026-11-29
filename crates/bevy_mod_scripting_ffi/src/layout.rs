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
    pub size: usize,
    /// `align_of` the real type
    pub align: usize,
    /// `size_of` the generated overlay struct
    pub overlay_size: usize,
    /// `align_of` the generated overlay struct
    pub overlay_align: usize,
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
    /// `#[pad] name: [u8; len]`, never read
    Pad(usize),
    /// A field of a [`FfiField`] type.
    Data {
        /// `size_of` its overlay
        size: usize,
        /// `align_of` its overlay
        align: usize,
        /// Its [`FfiField::INIT_MASK`]
        mask: &'static [bool],
        /// `offset_of!` it in the generated overlay struct
        offset: usize,
        /// Its [`FfiField::NICHE_FREE`]
        niche_free: bool,
        /// Its [`FfiField::VARIANTS`]
        variants: &'static [VariantBytes],
    },
}

impl Field {
    /// A field of type `T`, at `offset` in the generated overlay struct.
    pub const fn data<T: FfiField>(name: &'static str, offset: usize) -> Self {
        Self {
            name,
            kind: FieldKind::Data {
                size: size_of::<T::Overlay>(),
                align: align_of::<T::Overlay>(),
                mask: T::INIT_MASK,
                offset,
                niche_free: T::NICHE_FREE,
                variants: T::VARIANTS,
            },
        }
    }

    /// `#[pad] name: [u8; len]`.
    pub const fn pad(name: &'static str, len: usize) -> Self {
        Self {
            name,
            kind: FieldKind::Pad(len),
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
    pub const fn init_mask<const N: usize>(&self) -> [bool; N] {
        self.mask_where::<N>(None)
    }

    /// Checks the declared layout against the real type, then each probe. `N` is the real type's size.
    ///
    /// Panics at compile time with what is wrong.
    #[track_caller]
    pub const fn check<const N: usize>(&self, probes: &[Probe]) {
        self.check_layout();
        let multi = probes.len() > 1;

        // every probed byte is non-zero in at least one probe; an enum field's tag bytes are the compiler's, not the
        // probe's, and may be zero
        let mut f = 0;
        while f < self.fields.len() {
            if let FieldKind::Data { size, .. } = self.fields[f].kind {
                let (mut i, mut nonzero, mut probed) = (0, true, false);
                while i < size {
                    let (mut p, mut required, mut any) = (0, false, false);
                    while p < probes.len() {
                        if let Some(expected) = &probes[p].expected[f] {
                            probed = true;
                            let (mask, tag_len) = value_mask(&self.fields[f].kind, expected);
                            if i >= tag_len && mask[i] {
                                required = true;
                                // SAFETY: `mask` marks the bytes the value initializes
                                any |= unsafe { expected.bytes[i].assume_init() } != 0;
                            }
                        }
                        p += 1;
                    }
                    nonzero &= !required || any;
                    i += 1;
                }
                if probed && !nonzero {
                    let name = self.fields[f].name;
                    if multi {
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
            f += 1;
        }

        // each probe stored the expected values
        let mut p = 0;
        while p < probes.len() {
            let mut f = 0;
            while f < self.fields.len() {
                if let (FieldKind::Data { offset, .. }, Some(expected)) =
                    (&self.fields[f].kind, &probes[p].expected[f])
                    && !masked_eq(
                        probes[p].image,
                        *offset,
                        expected.bytes,
                        value_mask(&self.fields[f].kind, expected).0,
                    )
                {
                    let (overlay, name, text) = (self.overlay, self.fields[f].name, expected.text);
                    if multi {
                        concat_panic!(
                            "probe failed: `", display: overlay, "::", display: name, "` expected `",
                            display: text, "` in probe ", p
                        );
                    } else {
                        concat_panic!(
                            "probe failed: `", display: overlay, "::", display: name, "` expected `",
                            display: text, "`"
                        );
                    }
                }
                f += 1;
            }
            p += 1;
        }

        // each probed value occurs once in at least one probe, which pins the field's offset: the value can't be
        // another field's bytes read at the wrong place. Fields not probed in a probe (`_`) hold unknown bytes and are
        // left out of its image.
        let mut f = 0;
        while f < self.fields.len() {
            if let FieldKind::Data { .. } = self.fields[f].kind {
                let (mut p, mut probed, mut once) = (0, false, false);
                while p < probes.len() {
                    if let Some(expected) = &probes[p].expected[f] {
                        probed = true;
                        let image_mask = self.mask_where::<N>(Some(&probes[p]));
                        let mask = value_mask(&self.fields[f].kind, expected).0;
                        once |=
                            occurrences(probes[p].image, &image_mask, expected.bytes, mask) == 1;
                    }
                    p += 1;
                }
                if probed && !once {
                    let name = self.fields[f].name;
                    if multi {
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
            f += 1;
        }
    }

    /// Fields are aligned and at their struct offsets, and add up to the real type.
    #[track_caller]
    const fn check_layout(&self) {
        let (overlay, target) = (self.overlay, self.target);
        let (mut f, mut at) = (0, 0);
        while f < self.fields.len() {
            match self.fields[f].kind {
                FieldKind::Pad(len) => at += len,
                FieldKind::Data {
                    size,
                    align,
                    offset,
                    ..
                } => {
                    let name = self.fields[f].name;
                    if at % align != 0 {
                        concat_panic!(
                            "`", display: overlay, "::", display: name,
                            "` is misaligned, declare the padding before it with `#[pad]`"
                        );
                    }
                    // aligned fields of a `#[repr(C)]` struct get no padding between them, so this always holds
                    if at != offset {
                        concat_panic!(
                            "`", display: overlay, "::", display: name, "` is at offset ", offset,
                            " in the overlay struct, but the declaration puts it at ", at
                        );
                    }
                    at += size;
                }
            }
            f += 1;
        }
        if !self.exact {
            if at > self.size || self.overlay_size > self.size {
                concat_panic!(
                    "the fields and pads of `", display: overlay, "` don't fit in `", display: target, "`"
                );
            }
            if self.overlay_align > self.align {
                concat_panic!(
                    "`", display: overlay, "` is more aligned than `", display: target, "`"
                );
            }
            return;
        }
        if at != self.size || self.overlay_size != self.size {
            concat_panic!(
                "the fields and pads of `", display: overlay, "` don't add up to the size of `",
                display: target, "`"
            );
        }
        if self.overlay_align != self.align {
            concat_panic!(
                "`", display: overlay, "` has a different alignment than `", display: target, "`"
            );
        }
    }

    /// The initialized bytes of the declared fields. With a `probe`, only the fields it expects a value for, each with
    /// the bytes its value initializes (an enum field's probed variant).
    const fn mask_where<const N: usize>(&self, probe: Option<&Probe>) -> [bool; N] {
        let mut out = [false; N];
        let (mut f, mut at) = (0, 0);
        while f < self.fields.len() {
            match self.fields[f].kind {
                FieldKind::Pad(len) => at += len,
                FieldKind::Data { size, mask, .. } => {
                    let mask = match probe {
                        Some(probe) => match &probe.expected[f] {
                            Some(expected) => value_mask(&self.fields[f].kind, expected).0,
                            None => &[],
                        },
                        None => mask,
                    };
                    let mut i = 0;
                    // bytes past the end are dropped, an overlay too big for its type fails `check_layout`
                    while i < mask.len() && at + i < N {
                        out[at + i] = mask[i];
                        i += 1;
                    }
                    at += size;
                }
            }
            f += 1;
        }
        out
    }
}

/// An enum overlay as declared: a tag at offset 0, and per variant a payload that starts after it.
///
/// The C type is a union of the tag and one struct per data variant, each starting with the tag:
/// `union { const uint8_t tag; struct { const uint8_t _tag; float _0; } Some; }`.
pub struct EnumLayout<'a> {
    /// The overlay's Rust name, for errors
    pub overlay: &'static str,
    /// The real type's name as written, for errors
    pub target: &'static str,
    /// `size_of` the real type
    pub size: usize,
    /// `align_of` the real type
    pub align: usize,
    /// `size_of` the generated overlay union
    pub overlay_size: usize,
    /// `align_of` the generated overlay union
    pub overlay_align: usize,
    /// The `#[tag]` width in bytes
    pub tag_len: usize,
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

/// A value of one variant, for [`EnumLayout::check`].
pub struct VariantProbe<'a> {
    /// Which variant the value is, as the generated `match` sees it
    pub variant: usize,
    /// Its bytes and payload values
    pub probe: Probe<'a>,
}

impl EnumLayout<'_> {
    /// The bytes initialized in every variant: the tag. `N` is the real type's size.
    pub const fn init_mask<const N: usize>(&self) -> [bool; N] {
        let mut out = [false; N];
        let mut i = 0;
        while i < self.tag_len && i < N {
            out[i] = true;
            i += 1;
        }
        out
    }

    /// The bytes variant `v` initializes: the tag and its declared fields. `N` is the real type's size.
    pub const fn variant_mask<const N: usize>(&self, v: usize) -> [bool; N] {
        let mut out = self.variants[v].layout.mask_where::<N>(None);
        let mut i = 0;
        while i < self.tag_len && i < N {
            out[i] = true;
            i += 1;
        }
        out
    }

    /// Variant `v` as a writer outside Rust leaves it: the tag and the declared fields from its probe `image`, 0xFF in
    /// every other byte (pads, undeclared tail, padding inside fields). Reading this back as the real type and finding
    /// variant `v` proves the declared tag is the whole tag: an undeclared tag byte would be 0xFF here. `N` is the real
    /// type's size.
    pub const fn poisoned<const N: usize>(
        &self,
        v: usize,
        image: &[MaybeUninit<u8>],
    ) -> [MaybeUninit<u8>; N] {
        let mut out = [MaybeUninit::new(0xFF); N];
        let mut i = 0;
        while i < self.tag_len {
            out[i] = image[i];
            i += 1;
        }
        let fields = self.variants[v].layout.fields;
        let (mut f, mut at) = (0, 0);
        while f < fields.len() {
            match fields[f].kind {
                FieldKind::Pad(len) => at += len,
                FieldKind::Data { size, mask, .. } => {
                    let mut i = 0;
                    while i < mask.len() {
                        if mask[i] {
                            out[at + i] = image[at + i];
                        }
                        i += 1;
                    }
                    at += size;
                }
            }
            f += 1;
        }
        out
    }

    /// Checks the overlay against the real type, then each variant's payload against its probe (one per variant, in
    /// order), and that the tags tell the variants apart. `N` is the real type's size.
    ///
    /// Panics at compile time with what is wrong.
    #[track_caller]
    pub const fn check<const N: usize>(&self, probes: &[VariantProbe]) {
        let (overlay, target) = (self.overlay, self.target);
        // first, as a niche usually also changes the size: the compiler keeps the tag inside the payload instead of in
        // the declared tag bytes
        let mut v = 0;
        while v < self.variants.len() {
            let fields = self.variants[v].layout.fields;
            let mut f = 0;
            while f < fields.len() {
                if let FieldKind::Data {
                    niche_free: false, ..
                } = fields[f].kind
                {
                    let (name, field) = (self.variants[v].name, fields[f].name);
                    concat_panic!(
                        "`", display: overlay, "::", display: name, "::", display: field,
                        "` has invalid bit patterns (e.g. a `bool` or an enum), enum payloads must be niche-free"
                    );
                }
                f += 1;
            }
            v += 1;
        }
        if self.overlay_size != self.size {
            concat_panic!(
                "`", display: overlay, "` has a different size than `", display: target, "`"
            );
        }
        if self.overlay_align != self.align {
            concat_panic!(
                "`", display: overlay, "` has a different alignment than `", display: target, "`"
            );
        }
        let mut v = 0;
        while v < self.variants.len() {
            let name = self.variants[v].name;
            if probes[v].variant != v {
                concat_panic!(
                    "the probe of `", display: overlay, "::", display: name, "` is another variant"
                );
            }
            // every tag byte is read: const eval rejects reading padding, so a tag over padding fails here
            let (image, mut i, mut sum) = (probes[v].probe.image, 0, 0u32);
            while i < self.tag_len {
                // SAFETY: not at runtime, const eval reports an uninitialized byte as an error
                sum += unsafe { image[i].assume_init() } as u32;
                i += 1;
            }
            let _ = sum;
            self.variants[v]
                .layout
                .check::<N>(core::slice::from_ref(&probes[v].probe));
            v += 1;
        }

        let mut a = 0;
        while a < self.variants.len() {
            let mut b = a + 1;
            while b < self.variants.len() {
                // `TagWidth` keeps tags at 16 bytes or fewer
                let all = [true; 16];
                let tag_mask = all.split_at(self.tag_len).0;
                if masked_eq(probes[a].probe.image, 0, probes[b].probe.image, tag_mask) {
                    let (first, second) = (self.variants[a].name, self.variants[b].name);
                    concat_panic!(
                        "`", display: overlay, "::", display: first, "` and `", display: overlay, "::",
                        display: second, "` have the same tag bytes, declare the whole tag with `#[tag]`"
                    );
                }
                b += 1;
            }
            a += 1;
        }
    }
}

/// One variant of an enum overlay, for probing enum fields of other overlays: see [`FfiField::VARIANTS`].
pub struct VariantBytes {
    /// Its tag, as it is in memory
    pub tag: &'static [u8],
    /// The bytes it initializes: the tag and its declared fields
    pub mask: &'static [bool],
}

/// The bytes `expected` initializes in a field, and how many of them lead as a tag: for an enum field its variant's
/// (picked by the tag), else the field type's mask.
const fn value_mask(kind: &FieldKind, expected: &Expected) -> (&'static [bool], usize) {
    let FieldKind::Data { mask, variants, .. } = kind else {
        return (&[], 0);
    };
    let mut v = 0;
    while v < variants.len() {
        let tag = variants[v].tag;
        let (mut i, mut same) = (0, true);
        while i < tag.len() && same {
            // SAFETY: every value of an enum initializes its tag
            same = unsafe { expected.bytes[i].assume_init() } == tag[i];
            i += 1;
        }
        if same {
            return (variants[v].mask, tag.len());
        }
        v += 1;
    }
    (mask, 0)
}

/// `image[at..]` starts with `value` on the bytes where `mask` is true; other bytes are never read.
const fn masked_eq(
    image: &[MaybeUninit<u8>],
    at: usize,
    value: &[MaybeUninit<u8>],
    mask: &[bool],
) -> bool {
    let mut i = 0;
    while i < mask.len() {
        // SAFETY: `mask` marks initialized bytes, `check_layout` keeps fields inside the image
        if mask[i] && unsafe { image[at + i].assume_init() != value[i].assume_init() } {
            return false;
        }
        i += 1;
    }
    true
}

/// The number of offsets of `image` at which `needle` occurs, comparing the bytes initialized in both.
const fn occurrences(
    image: &[MaybeUninit<u8>],
    image_mask: &[bool],
    needle: &[MaybeUninit<u8>],
    needle_mask: &[bool],
) -> usize {
    let (mut count, mut at) = (0, 0);
    while at + needle.len() <= image.len() {
        let (mut i, mut hit) = (0, true);
        while i < needle.len() && hit {
            // SAFETY: both masks mark initialized bytes
            hit = !needle_mask[i]
                || (image_mask[at + i]
                    && unsafe { image[at + i].assume_init() == needle[i].assume_init() });
            i += 1;
        }
        if hit {
            count += 1;
        }
        at += 1;
    }
    count
}
