//! Place (resolved once, walked per access), one case per kind of path: walking a built place, and building it from
//! the script's keys then walking it.
#![allow(missing_docs, clippy::unwrap_used)]

use std::{any::TypeId, collections::BTreeMap, hint::black_box};

use bevy_ecs::world::World;
use bevy_math::{Rect, Vec3};
use bevy_mod_scripting_ffi::register_overlays;
use bevy_mod_scripting_schema::{
    ElementKey, MemberKey, Place, Schema, sources::reflection::insert_registered_types,
};
use bevy_ptr::Ptr;
use bevy_reflect::{Reflect, TypeRegistry, std_traits::ReflectDefault};
use criterion::{Criterion, criterion_group, criterion_main};

#[derive(Reflect, Default)]
struct Stats {
    armor: f32,
    health: f32,
}

/// No `ReflectDefault` nor `FromReflect`: no value to measure, so its fields stay reflection steps
#[derive(Reflect, Default)]
#[reflect(from_reflect = false)]
struct Unmeasured {
    health: f32,
    rect: Rect,
}

/// No overlay: its variant fields are reached by reflection
#[derive(Reflect, Default)]
enum Shape {
    #[default]
    Point,
    Circle {
        radius: f32,
    },
}

/// Measured from its `ReflectDefault`
#[derive(Reflect, Default)]
#[reflect(Default, from_reflect = false)]
struct Player {
    name: String,
    level: u32,
    stats: Stats,
    rect: Rect,
    list: Vec<Vec3>,
    array: [Vec3; 3],
    map: BTreeMap<u32, Vec3>,
    maybe: Option<Vec3>,
    shape: Shape,
    unmeasured: Unmeasured,
}

enum Step {
    Name(&'static str),
    Index(u32),
    Position(usize),
    Key(u32),
}

// TODO: the comparison against `ReferencePath`, which is gone; kept as the baseline numbers came from it
// fn reference_path(steps: &[Step]) -> ReferencePath {
//     let mut path = ReferencePath::default();
//     for step in steps {
//         path.push(match step {
//             Step::Name(name) => ReferencePart::StringAccess(Cow::Borrowed(name)),
//             Step::Index(index) => ReferencePart::IntegerAccess(i64::from(*index)),
//             Step::Position(position) => ReferencePart::IntegerAccess(*position as i64),
//             Step::Key(key) => ReferencePart::MapAccess(Box::new(*key)),
//         });
//     }
//     path
// }

/// The glue's keys: names interned once (e.g. per Lua string), so building a place doesn't look up strings.
enum GlueKey {
    Member(MemberKey),
    Position(usize),
    Key(u32),
}

fn keys(schema: &Schema, steps: &[Step]) -> Vec<GlueKey> {
    steps
        .iter()
        .map(|step| match step {
            Step::Name(name) => {
                GlueKey::Member(MemberKey::Name(schema.symbols().symbol_of(name).unwrap()))
            }
            Step::Index(index) => GlueKey::Member(MemberKey::Index(*index)),
            Step::Position(position) => GlueKey::Position(*position),
            Step::Key(key) => GlueKey::Key(*key),
        })
        .collect()
}

fn place(
    schema: &Schema,
    root_type: bevy_mod_scripting_schema::TypeIndex,
    keys: &[GlueKey],
) -> Place {
    let mut place = Place::root(schema, root_type);
    for key in keys {
        match key {
            GlueKey::Member(member_key) => place.field(schema, *member_key),
            GlueKey::Position(position) => place.element(schema, ElementKey::Position(*position)),
            GlueKey::Key(key) => place.element(schema, ElementKey::Key(std::sync::Arc::new(*key))),
        }
        .unwrap();
    }
    place
}

/// One benchmarked op, never inlined: a call per iteration to count by (callgrind), the same in every variant.
#[inline(never)]
fn op<T>(routine: impl FnOnce() -> T) -> T {
    routine()
}

fn benches(criterion: &mut Criterion) {
    let mut registry = TypeRegistry::new();
    registry.register::<Player>();
    register_overlays(&mut registry);
    let mut schema = Schema::default();
    assert!(insert_registered_types(&mut schema, &registry, &mut World::new()).is_empty());
    schema.finalize_tables();

    let player = Player {
        name: "a".into(),
        level: 1,
        stats: Stats {
            armor: 1.0,
            health: 2.0,
        },
        rect: Rect::new(0.0, 0.0, 3.0, 4.0),
        list: vec![Vec3::ONE; 4],
        array: [Vec3::ONE; 3],
        map: BTreeMap::from([(7, Vec3::ONE)]),
        maybe: Some(Vec3::ONE),
        shape: Shape::Circle { radius: 5.0 },
        unmeasured: Unmeasured {
            health: 6.0,
            rect: Rect::new(0.0, 0.0, 3.0, 4.0),
        },
    };
    let root_ptr = Ptr::from(&player);
    let root_type = schema.type_index_of(TypeId::of::<Player>()).unwrap();

    use Step::*;
    let cases: [(&str, Vec<Step>); 9] = [
        (
            "player.rect.max.y",
            vec![Name("rect"), Name("max"), Name("y")],
        ),
        ("player.stats.health", vec![Name("stats"), Name("health")]),
        (
            "player.array[1].x",
            vec![Name("array"), Position(1), Name("x")],
        ),
        (
            "player.unmeasured.health",
            vec![Name("unmeasured"), Name("health")],
        ),
        (
            "player.unmeasured.rect.max.y",
            vec![Name("unmeasured"), Name("rect"), Name("max"), Name("y")],
        ),
        (
            "player.list[2].z",
            vec![Name("list"), Position(2), Name("z")],
        ),
        ("player.map[7].y", vec![Name("map"), Key(7), Name("y")]),
        (
            "player.maybe[0].y",
            vec![Name("maybe"), Index(0), Name("y")],
        ),
        ("player.shape.radius", vec![Name("shape"), Name("radius")]),
    ];

    for (label, steps) in &cases {
        let mut group = criterion.benchmark_group(*label);
        let keys = keys(&schema, steps);

        // per access: the path exists, walk it and read the f32
        // TODO: `ReferencePath` comparison, `root_value: &dyn PartialReflect = &player`
        // let path = reference_path(steps);
        // group.bench_function("walk/reference_path", |bencher| {
        //     bencher.iter(|| {
        //         op(|| {
        //             let value = black_box(&path)
        //                 .reflect_element(black_box(root_value), &registry)
        //                 .ok()
        //                 .flatten()
        //                 .unwrap();
        //             *value.try_downcast_ref::<f32>().unwrap()
        //         })
        //     })
        // });
        let built = place(&schema, root_type, &keys);
        let built_steps: Vec<_> = built
            .segments()
            .iter()
            .map(|segment| &segment.step)
            .collect();
        eprintln!("{label}: {built_steps:?}");
        group.bench_function("walk/place", |bencher| {
            bencher.iter(|| {
                op(|| {
                    // SAFETY: the root is the place's root type, borrowed for the walk; the place ends at an f32
                    unsafe {
                        *black_box(&built)
                            .walk_to_pointer(&schema, black_box(root_ptr))
                            .unwrap()
                            .deref::<f32>()
                    }
                })
            })
        });

        // per index op: build the path from the script's keys, then walk it once
        // TODO: `ReferencePath` comparison
        // group.bench_function("build+walk/reference_path", |bencher| {
        //     bencher.iter(|| {
        //         op(|| {
        //             let path = reference_path(black_box(steps));
        //             let value = path
        //                 .reflect_element(black_box(root_value), &registry)
        //                 .ok()
        //                 .flatten()
        //                 .unwrap();
        //             *value.try_downcast_ref::<f32>().unwrap()
        //         })
        //     })
        // });
        group.bench_function("build+walk/place", |bencher| {
            bencher.iter(|| {
                op(|| {
                    let built = place(&schema, root_type, black_box(&keys));
                    // SAFETY: as above
                    unsafe {
                        *built
                            .walk_to_pointer(&schema, black_box(root_ptr))
                            .unwrap()
                            .deref::<f32>()
                    }
                })
            })
        });
        group.finish();
    }
}

criterion_group! {
    name = place_benches;
    config = Criterion::default()
        .warm_up_time(std::time::Duration::from_millis(300))
        .measurement_time(std::time::Duration::from_secs(1))
        .sample_size(30);
    targets = benches
}
criterion_main!(place_benches);
