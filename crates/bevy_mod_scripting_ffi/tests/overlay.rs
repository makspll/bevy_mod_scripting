//! Overlays that must compile and mirror the real values.

#[path = "ui/support/foreign.rs"]
mod foreign;

use core::num::{NonZeroU8, NonZeroU32};

use bevy_color::{Color, Hsla};
use bevy_ecs::entity::Entity;
use bevy_math::{Dir3, Isometry3d, Rect};
use bevy_mod_scripting_ffi::{
    CDecl, CNameConflict, FfiField, OverlayInfo, cdef, overlay_info, unsafe_c_overlay,
};
use bevy_shape::{BoundingSphere, Ray3d};
use bevy_transform::components::{GlobalTransform, Transform};

type ColorC = <Color as FfiField>::Overlay;
type TransformC = <Transform as FfiField>::Overlay;
type Ray3dC = <Ray3d as FfiField>::Overlay;
type BoundingSphereC = <BoundingSphere as FfiField>::Overlay;

unsafe_c_overlay! {
    #[probe(foreign::Vec3::new(1.1, 2.2, 3.3))]
    foreign::Vec3 as Vec3C {
        #[probe = 1.1] x: f32,
        #[probe = 2.2] y: f32,
        #[probe = 3.3] z: f32,
    }
}

unsafe_c_overlay! {
    #[probe(foreign::Vec3A::new(1.1, 2.2, 3.3))]
    foreign::Vec3A as Vec3AC {
        #[probe = 1.1] x: f32,
        #[probe = 2.2] y: f32,
        #[probe = 3.3] z: f32,
        #[opaque] #[probe = _] _w: f32,
    }
}

unsafe_c_overlay! {
    #[probe(foreign::Mat3::from_cols(
        foreign::Vec3::new(1.1, 2.2, 3.3),
        foreign::Vec3::new(4.4, 5.1, 6.6),
        foreign::Vec3::new(7.7, 8.8, 9.9),
    ))]
    foreign::Mat3 as Mat3C {
        #[probe = foreign::Vec3::new(1.1, 2.2, 3.3)] x_axis: foreign::Vec3,
        #[probe = foreign::Vec3::new(4.4, 5.1, 6.6)] y_axis: foreign::Vec3,
        #[probe = foreign::Vec3::new(7.7, 8.8, 9.9)] z_axis: foreign::Vec3,
    }
}

unsafe_c_overlay! {
    #[probe(foreign::Foo::new(0x11, 0x2233_4455))]
    #[c_name = "foreign_Foo"]
    foreign::Foo as FooC {
        #[probe = 0x11] a: u8,
        #[pad] _p0: [u8; 3],
        #[probe = 0x2233_4455] b: u32,
    }
}

unsafe_c_overlay! {
    #[probe(foreign::FooPair::new(
        foreign::Foo::new(0x11, 0x2233_4455),
        foreign::Foo::new(0x66, 0x7788_99AA),
    ))]
    foreign::FooPair as FooPairC {
        #[probe = foreign::Foo::new(0x11, 0x2233_4455)] first: foreign::Foo,
        #[probe = foreign::Foo::new(0x66, 0x7788_99AA)] second: foreign::Foo,
    }
}

unsafe_c_overlay! {
    #[probe(foreign::Handle::new(0x0102_0304, 0x0506_0708))]
    foreign::Handle as HandleC {
        #[opaque] #[probe = 0x0102_0304] id: u32,
        #[opaque] #[probe = 0x0506_0708] generation: u32,
    }
}

unsafe_c_overlay! {
    #[probe(foreign::Velocity::new(1.1, foreign::Vec3A::new(2.2, 3.3, 4.4)))]
    foreign::Velocity as VelocityC {
        #[probe = 1.1] speed: f32,
        #[pad] _p0: [u8; 12],
        #[probe = foreign::Vec3A::new(2.2, 3.3, 4.4)] dir: foreign::Vec3A,
    }
}

unsafe_c_overlay! {
    #[probe(foreign::Flags::new(true, false, false))]
    #[probe(foreign::Flags::new(false, true, false))]
    #[probe(foreign::Flags::new(false, false, true))]
    foreign::Flags as FlagsC {
        #[probe(true, false, false)] a: bool,
        #[probe(false, true, false)] b: bool,
        #[probe(false, false, true)] c: bool,
    }
}

unsafe_c_overlay! {
    enum foreign::Shape as ShapeC {
        #[tag] tag: [u8; 4],
        #[probe(foreign::Shape::Circle(1.1))]
        Circle { #[probe = 1.1] _0: f32 },
        #[probe(foreign::Shape::Rect { w: 1.1, h: 2.2 })]
        Rect { #[probe = 1.1] w: f32, #[probe = 2.2] h: f32 },
        Empty {},
    }
}

unsafe_c_overlay! {
    enum foreign::Marked as MarkedC {
        #[tag] tag: [u8; 4],
        #[probe(foreign::Marked::A(0x1122_3344, core::marker::PhantomData))]
        A { #[probe = 0x1122_3344] _0: u32, #[zst] _1: core::marker::PhantomData<u8> },
        B {},
    }
}

unsafe_c_overlay! {
    // an enum field is probed by its tag and the probed variant's payload, zero tag bytes included
    #[probe(foreign::Holder::new(foreign::Shape::Rect { w: 1.1, h: 2.2 }, 0x1122_3344))]
    foreign::Holder as HolderC {
        #[probe = foreign::Shape::Rect { w: 1.1, h: 2.2 }] shape: foreign::Shape,
        #[probe = 0x1122_3344] x: u32,
    }
}

// a private niche field (`#[opaque]`), declared per endianness like bevy's `Entity`
#[cfg(target_endian = "little")]
unsafe_c_overlay! {
    #[probe(foreign::Id::from_bits(0x1122_3344_5566_7788))]
    foreign::Id as IdC {
        #[opaque] #[probe = NonZeroU32::new(0x5566_7788).unwrap()] index: NonZeroU32,
        #[opaque] #[probe = 0x1122_3344] generation: u32,
    }
}

#[cfg(target_endian = "big")]
unsafe_c_overlay! {
    #[probe(foreign::Id::from_bits(0x1122_3344_5566_7788))]
    foreign::Id as IdC {
        #[opaque] #[probe = 0x1122_3344] generation: u32,
        #[opaque] #[probe = NonZeroU32::new(0x5566_7788).unwrap()] index: NonZeroU32,
    }
}

// niche enums: `None` is an invalid value of `Some`'s field, at the declared tag bytes (after pads on big-endian)
#[cfg(target_endian = "little")]
unsafe_c_overlay! {
    enum foreign::MaybeId as MaybeIdC {
        #[tag] tag: [u8; 4],
        #[untagged]
        #[probe(foreign::MaybeId::Some(foreign::Id::from_bits(0x1122_3344_5566_7788)))]
        Some { #[probe = foreign::Id::from_bits(0x1122_3344_5566_7788)] _0: foreign::Id },
        None {},
    }
}

#[cfg(target_endian = "big")]
unsafe_c_overlay! {
    enum foreign::MaybeId as MaybeIdC {
        #[pad] _p0: [u8; 4],
        #[tag] tag: [u8; 4],
        #[untagged]
        #[probe(foreign::MaybeId::Some(foreign::Id::from_bits(0x1122_3344_5566_7788)))]
        Some { #[probe = foreign::Id::from_bits(0x1122_3344_5566_7788)] _0: foreign::Id },
        None {},
    }
}

unsafe_c_overlay! {
    #[probe(foreign::Gap::new(0x1122, NonZeroU8::new(0x33).unwrap()))]
    foreign::Gap as GapC {
        #[probe = 0x1122] a: u16,
        #[probe = NonZeroU8::new(0x33).unwrap()] b: NonZeroU8,
        #[pad] _p0: [u8; 1],
    }
}

unsafe_c_overlay! {
    // the niche after pads: C keeps the tag in an anonymous struct
    enum foreign::GapNiche as GapNicheC {
        #[pad] _p0: [u8; 2],
        #[tag] tag: [u8; 1],
        #[untagged]
        #[probe(foreign::GapNiche::A(foreign::Gap::new(0x1122, NonZeroU8::new(0x33).unwrap())))]
        A { #[probe = foreign::Gap::new(0x1122, NonZeroU8::new(0x33).unwrap())] _0: foreign::Gap },
        B {},
    }
}

unsafe_c_overlay! {
    enum foreign::Niche as NicheC {
        #[tag] tag: [u8; 1],
        #[untagged]
        #[probe(foreign::Niche::A(true))]
        A { #[probe = true] _0: bool },
        B {},
    }
}

unsafe_c_overlay! {
    // a niche enum field is probed by its variant too, the untagged one when no tag matches
    #[probe(foreign::Slot::new(Some(Entity::from_bits(0x1122_3344_5566_7788)), 0x0102_0304))]
    foreign::Slot as SlotC {
        #[probe = Some(Entity::from_bits(0x1122_3344_5566_7788))] target: Option<Entity>,
        #[probe = 0x0102_0304] x: u32,
        #[pad] _p0: [u8; 4],
    }
}

type OptionNonZeroU32C = <Option<NonZeroU32> as FfiField>::Overlay;
type OptionEntityC = <Option<Entity> as FfiField>::Overlay;
type OptionF32C = <Option<f32> as FfiField>::Overlay;
type OptionVec4C = <Option<glam::Vec4> as FfiField>::Overlay;
type OptionVec3C = <Option<glam::Vec3> as FfiField>::Overlay;
type EulerRotC = <glam::EulerRot as FfiField>::Overlay;

/// Reads a real value through its overlay.
fn view<T: FfiField>(value: &T) -> T::Overlay {
    // SAFETY: FfiField guarantees Overlay mirrors T
    unsafe { *(value as *const T).cast::<T::Overlay>() }
}

/// Reads an overlay value made outside Rust (like a script's `ffi.new`) back as the real type.
/// The overlay sits after a 4-byte field in a 16-aligned holder, so if its align is below the real type's
/// it lands misaligned and the read aborts (debug assertions, Miri).
fn round_trip<T: FfiField + Copy>(overlay: T::Overlay) -> T {
    #[repr(C, align(16))]
    struct Holder<O> {
        _lead: f32,
        value: O,
    }
    let holder = Holder {
        _lead: 0.0,
        value: overlay,
    };
    // SAFETY: FfiField guarantees Overlay mirrors T, including alignment
    unsafe { *(&holder.value as *const T::Overlay).cast::<T>() }
}

#[test]
fn overlays_mirror_real_values() {
    let c: Vec3C = view(&foreign::Vec3::new(1.0, 2.0, 3.0));
    assert_eq!((c.x, c.y, c.z), (1.0, 2.0, 3.0));
    assert_eq!(round_trip::<foreign::Vec3>(c).y, 2.0);

    let c: Vec3AC = view(&foreign::Vec3A::new(1.0, 2.0, 3.0));
    assert_eq!((c.x, c.y, c.z), (1.0, 2.0, 3.0));
    assert_eq!(round_trip::<foreign::Vec3A>(c).y, 2.0);

    let c: VelocityC = view(&foreign::Velocity::new(
        1.0,
        foreign::Vec3A::new(2.0, 3.0, 4.0),
    ));
    assert_eq!((c.speed, c.dir.z), (1.0, 4.0));
    assert_eq!(round_trip::<foreign::Velocity>(c).dir.x, 2.0);

    let m = foreign::Mat3::from_cols(
        foreign::Vec3::new(1.0, 2.0, 3.0),
        foreign::Vec3::new(4.0, 5.0, 6.0),
        foreign::Vec3::new(7.0, 8.0, 9.0),
    );
    let c: Mat3C = view(&m);
    assert_eq!((c.x_axis.x, c.y_axis.y, c.z_axis.z), (1.0, 5.0, 9.0));

    let c: FooC = view(&foreign::Foo::new(7, 9));
    assert_eq!((c.a, c.b), (7, 9));

    let c: FooPairC = view(&foreign::FooPair::new(
        foreign::Foo::new(1, 2),
        foreign::Foo::new(3, 4),
    ));
    assert_eq!((c.first.a, c.second.b), (1, 4));

    let c: HandleC = view(&foreign::Handle::new(3, 4));
    assert_eq!((c.id, c.generation), (3, 4));

    let c: FlagsC = view(&foreign::Flags::new(false, true, false));
    assert_eq!((c.a, c.b, c.c), (false, true, false));
    assert!(round_trip::<foreign::Flags>(c).b);

    // enums: the tag tells the variant, the active payload mirrors it, and code outside Rust switches variant by
    // writing a whole payload, then the tag
    // SAFETY: payloads are read only when the tag says they are active
    unsafe {
        let c: ShapeC = view(&foreign::Shape::Rect { w: 1.0, h: 2.0 });
        assert_eq!((c.tag, c.Rect.w, c.Rect.h), (ShapeC::TAG_Rect, 1.0, 2.0));
        assert_eq!(view(&foreign::Shape::Empty).tag, ShapeC::TAG_Empty);
        let mut c: ShapeC = view(&foreign::Shape::Empty);
        c.Circle._0 = 3.0;
        c.tag = ShapeC::TAG_Circle;
        assert!(matches!(
            round_trip::<foreign::Shape>(c),
            foreign::Shape::Circle(3.0)
        ));

        let o: OptionF32C = view(&Some(2.5f32));
        assert_eq!((o.tag, o.Some._0), (OptionF32C::TAG_Some, 2.5));
        assert_eq!(view(&None::<f32>).tag, OptionF32C::TAG_None);
        let mut o: OptionVec3C = view(&None::<glam::Vec3>);
        o.Some._0 = view(&glam::Vec3::new(1.0, 2.0, 3.0));
        o.tag = OptionVec3C::TAG_Some;
        assert_eq!(
            round_trip::<Option<glam::Vec3>>(o),
            Some(glam::Vec3::new(1.0, 2.0, 3.0))
        );

        let r: EulerRotC = view(&glam::EulerRot::XZXEx);
        assert_eq!(r.tag, EulerRotC::TAG_XZXEx);
        assert_ne!(EulerRotC::TAG_ZYX, EulerRotC::TAG_XZXEx);

        // the whole tag is declared (16 bytes on SIMD backends): writing it over garbage gives the real bytes
        const N: usize = size_of::<Option<glam::Vec4>>();
        let v = glam::Vec4::new(1.0, 2.0, 3.0, 4.0);
        let mut o: OptionVec4C = core::mem::transmute([0xFFu8; N]);
        o.Some._0 = view(&v);
        o.tag = OptionVec4C::TAG_Some;
        // every byte of `Some(v)` is initialized, the tag and the payload
        assert_eq!(
            core::mem::transmute::<OptionVec4C, [u8; N]>(o),
            core::mem::transmute::<Option<glam::Vec4>, [u8; N]>(Some(v))
        );

        let m: MarkedC = view(&foreign::Marked::A(7, core::marker::PhantomData));
        assert_eq!((m.tag, m.A._0), (MarkedC::TAG_A, 7));

        let h: HolderC = view(&foreign::Holder::new(foreign::Shape::Circle(2.0), 9));
        assert_eq!(
            (h.shape.tag, h.shape.Circle._0, h.x),
            (ShapeC::TAG_Circle, 2.0, 9)
        );

        // niche enums: the untagged variant's field holds the tag, `TAG_*` are its invalid values naming the others
        let o: OptionNonZeroU32C = view(&NonZeroU32::new(7));
        assert_eq!(o.Some._0.get(), 7);
        assert_eq!(view(&None::<NonZeroU32>).tag, OptionNonZeroU32C::TAG_None);
        let e = Entity::from_bits(0x0000_0002_0000_0005);
        let o: OptionEntityC = view(&Some(e));
        // C sees the index as stored, `index ^ u32::MAX`
        assert_eq!(
            (o.Some._0.index.get() ^ u32::MAX, o.Some._0.generation),
            (e.index_u32(), 2)
        );
        assert_eq!(round_trip::<Option<Entity>>(o), Some(e));
        assert!(view(&foreign::Niche::A(true)).A._0);
        assert_eq!(view(&foreign::Niche::B).tag, NicheC::TAG_B);
        // on big-endian these tags sit after pads, as `tag.value`
        #[cfg(target_endian = "little")]
        {
            assert_eq!(view(&None::<Entity>).tag, OptionEntityC::TAG_None);
            assert_eq!(view(&foreign::MaybeId::None).tag, MaybeIdC::TAG_None);
            let s: SlotC = view(&foreign::Slot::new(None, 3));
            assert_eq!((s.target.tag, s.x), (OptionEntityC::TAG_None, 3));
        }
        let g: GapNicheC = view(&foreign::GapNiche::A(foreign::Gap::new(
            7,
            NonZeroU8::new(9).unwrap(),
        )));
        assert_eq!((g.A._0.a, g.A._0.b.get()), (7, 9));
        assert_eq!(view(&foreign::GapNiche::B).tag.value, GapNicheC::TAG_B);

        // shipped bevy overlays
        let c: ColorC = view(&Color::Hsla(Hsla::new(10.0, 0.5, 0.25, 1.0)));
        assert_eq!(
            (c.tag, c.Hsla._0.hue, c.Hsla._0.lightness),
            (ColorC::TAG_Hsla, 10.0, 0.25)
        );
    }

    let t = Transform::from_xyz(1.0, 2.0, 3.0).with_scale(glam::Vec3::splat(4.0));
    let c: TransformC = view(&t);
    assert_eq!((c.translation.y, c.scale.z, c.rotation.w), (2.0, 4.0, 1.0));
    assert_eq!(round_trip::<Transform>(c), t);
    let g = GlobalTransform::from(t);
    assert_eq!(view(&g)._0.translation.z, 3.0);
    let r = Ray3d::new(glam::Vec3::X, Dir3::Y);
    let c: Ray3dC = view(&r);
    assert_eq!((c.origin.x, c.direction._0.y), (1.0, 1.0));
    let i = Isometry3d::from_xyz(1.0, 2.0, 3.0);
    assert_eq!(view(&i).translation.y, 2.0);
    let b: BoundingSphereC = view(&BoundingSphere::new(glam::Vec3::Z, 2.5));
    assert_eq!((b.center.z, b.sphere.radius), (1.0, 2.5));
    assert_eq!(
        view(&Rect::new(1.0, 2.0, 3.0, 4.0)).max.y,
        Rect::new(1.0, 2.0, 3.0, 4.0).max.y
    );
}

#[test]
fn generated_metadata() {
    // C declarations: own typedef only, field types first and once, `#[c_name]` respected
    const FOO: &str = "typedef struct __attribute__((aligned(4))) foreign_Foo { uint8_t a; const uint8_t _p0_0, _p0_1, _p0_2; uint32_t b; } foreign_Foo;\n";
    const PAIR: &str = "typedef struct __attribute__((aligned(4))) FooPairC { foreign_Foo first; foreign_Foo second; } FooPairC;\n";
    let (foo, pair) = (
        <foreign::Foo as FfiField>::C_DECL,
        <foreign::FooPair as FfiField>::C_DECL,
    );
    assert_eq!((foo.cdef, pair.cdef), (FOO, PAIR));
    assert_eq!(cdef(&[pair, foo]).unwrap(), format!("{FOO}{PAIR}"));
    assert!(
        <foreign::Vec3A as FfiField>::C_DECL
            .cdef
            .starts_with("typedef struct __attribute__((aligned(16))) Vec3AC {")
    );
    assert!(
        pair.header.contains(
            "_Static_assert(offsetof(FooPairC, second) == 8, \"FooPairC.second offset\");"
        )
    );
    let impostor = CDecl {
        cdef: "typedef struct foreign_Foo { float x; } foreign_Foo;\n",
        ..foo
    };
    assert_eq!(cdef(&[foo, impostor]), Err(CNameConflict("foreign_Foo")));

    // init masks
    const FOO_MASK: [bool; 8] = [true, false, false, false, true, true, true, true];
    assert_eq!(
        <foreign::Foo as FfiField>::ALWAYS_INITIALIZED_MASK,
        &FOO_MASK
    );
    assert_eq!(
        <foreign::FooPair as FfiField>::ALWAYS_INITIALIZED_MASK,
        &[FOO_MASK, FOO_MASK].concat()[..]
    );
    assert_eq!(
        <foreign::Mat3 as FfiField>::ALWAYS_INITIALIZED_MASK,
        &[true; 36]
    );
    assert_eq!(
        <foreign::Vec3A as FfiField>::ALWAYS_INITIALIZED_MASK,
        &[true; 16]
    );

    // enums: a union of the tag and one struct per data variant, each starting with the tag; only the tag is
    // initialized in every variant
    let shape = <foreign::Shape as FfiField>::C_DECL;
    assert_eq!(
        shape.cdef,
        "typedef union __attribute__((aligned(4))) ShapeC { const uint32_t tag; \
         struct { const uint32_t _tag; float _0; } Circle; \
         struct { const uint32_t _tag; float w; float h; } Rect; } ShapeC;\n"
    );
    assert!(
        shape
            .header
            .contains("_Static_assert(offsetof(ShapeC, Rect.h) == 8, \"ShapeC.Rect.h offset\");")
    );
    assert_eq!(
        <foreign::Shape as FfiField>::ALWAYS_INITIALIZED_MASK,
        &[[true; 4], [false; 4], [false; 4]].concat()[..]
    );
    assert_eq!(
        <Option<f32> as FfiField>::C_DECL.cdef,
        "typedef union __attribute__((aligned(4))) OptionF32C { const uint32_t tag; \
         struct { const uint32_t _tag; float _0; } Some; } OptionF32C;\n"
    );
    assert_eq!(
        <glam::EulerRot as FfiField>::C_DECL.cdef,
        "typedef union __attribute__((aligned(1))) EulerRotC { const uint8_t tag; } EulerRotC;\n"
    );

    // niche types are `const` in C: writing an invalid value (a zero `NonZeroU32`) would be UB. A niche enum has no
    // tag of its own, `tag` overlaps the untagged variant's field
    assert_eq!(
        <Option<NonZeroU32> as FfiField>::C_DECL.cdef,
        "typedef union __attribute__((aligned(4))) OptionNonZeroU32C { const uint32_t tag; \
         struct { const uint32_t _0; } Some; } OptionNonZeroU32C;\n"
    );
    #[cfg(target_endian = "little")]
    {
        assert_eq!(
            <Entity as FfiField>::C_DECL.cdef,
            "typedef struct __attribute__((aligned(8))) EntityC { const uint32_t index; uint32_t generation; } \
             EntityC;\n"
        );
        assert_eq!(
            <Option<Entity> as FfiField>::C_DECL.cdef,
            "typedef union __attribute__((aligned(8))) OptionEntityC { const uint32_t tag; \
             struct { EntityC _0; } Some; } OptionEntityC;\n"
        );
        assert_eq!(
            <Option<Entity> as FfiField>::ALWAYS_INITIALIZED_MASK,
            &[[true; 4], [false; 4]].concat()[..]
        );
    }
    // `#[read_only]` (types with invariants): every C field is `const`, and so is a field of such a type
    assert_eq!(
        <Dir3 as FfiField>::C_DECL.cdef,
        "typedef struct __attribute__((aligned(4))) Dir3C { const Vec3C _0; } Dir3C;\n"
    );
    assert_eq!(
        <Ray3d as FfiField>::C_DECL.cdef,
        "typedef struct __attribute__((aligned(4))) Ray3dC { Vec3C origin; const Dir3C direction; } Ray3dC;\n"
    );
    const { assert!(<Dir3 as FfiField>::C_READ_ONLY && !<Ray3d as FfiField>::C_READ_ONLY) };

    // a tag after pads sits in an anonymous struct, so it is still `tag`
    let gap_niche = <foreign::GapNiche as FfiField>::C_DECL;
    assert_eq!(
        gap_niche.cdef,
        "typedef union __attribute__((aligned(2))) GapNicheC { struct { const uint8_t _p0_0, _p0_1; \
         const uint8_t tag; }; struct { GapC _0; } A; } GapNicheC;\n"
    );
    assert!(
        gap_niche
            .header
            .contains("_Static_assert(offsetof(GapNicheC, tag) == 2, \"GapNicheC.tag offset\");")
    );

    // what scripts see: the fields they can name (no pads, no `#[opaque]` fields), the variants with their tags
    let field_names = |info: OverlayInfo| {
        info.fields
            .iter()
            .map(|field| field.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(field_names(overlay_info::<foreign::Foo>()), ["a", "b"]);
    assert_eq!(
        field_names(overlay_info::<foreign::FooPair>()),
        ["first", "second"]
    );
    assert!(
        overlay_info::<Entity>().fields.is_empty(),
        "opaque fields are copied whole"
    );
    let option = overlay_info::<Option<NonZeroU32>>();
    let variant = |name| option.variants.iter().find(|v| v.name == name).unwrap();
    assert_eq!(
        (variant("None").tag, variant("None").tag_offset),
        (&[0u8; 4][..], 0)
    );
    assert!(
        variant("Some").tag.is_empty(),
        "the untagged variant has no tag"
    );
    assert_eq!(variant("Some").fields[0].name, "_0");
    assert!((variant("Some").fields[0].info)().c_read_only);

    // niche-free: every bit pattern is valid, so the type can be an enum payload
    const {
        assert!(<glam::Vec3 as FfiField>::NICHE_FREE && <foreign::FooPair as FfiField>::NICHE_FREE);
        assert!(!<bool as FfiField>::NICHE_FREE && !<foreign::Flags as FfiField>::NICHE_FREE);
        assert!(!<foreign::Shape as FfiField>::NICHE_FREE);
        assert!(!<NonZeroU32 as FfiField>::NICHE_FREE && !<Entity as FfiField>::NICHE_FREE);
        assert!(!<Option<Entity> as FfiField>::NICHE_FREE);
    }
}
