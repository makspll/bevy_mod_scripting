//! Field get / set through `Reprs` (the new `__index` / `__newindex`) against today's `dispatch` (`index_name`,
//! `set_index`), both on a component in a world, claims included. The glue's keys are interned once, as in the place
//! bench; building the field's place is part of every op.
#![allow(missing_docs, clippy::unwrap_used)]

use std::{
    collections::{HashMap, VecDeque},
    hint::black_box,
    sync::Arc,
};

use bevy_ecs::{
    component::Component,
    reflect::{AppTypeRegistry, ReflectComponent},
    world::World,
};
use bevy_mod_scripting_asset::Language;
use bevy_mod_scripting_bindings::{
    AppScriptFunctionRegistry, CurrentScriptAttachment, FunctionCallContext, ReflectReference,
    ScriptValue, WorldExtensions, dispatch,
};
use bevy_mod_scripting_call::{
    Arg, ArgTable, ArgVisitor, CallError, Callable, Frame, ListSink, MapSink, ReprRegistry, Sink,
};
use bevy_mod_scripting_reference::Reference;
use bevy_mod_scripting_schema::{
    MemberKey, Schema, TypeIndex, sources::reflection::insert_registered_types,
};
use bevy_mod_scripting_world::WorldAccessGuard;
use bevy_reflect::Reflect;
use criterion::{Criterion, criterion_group, criterion_main};

#[derive(Component, Reflect, Default)]
#[reflect(Component)]
struct Stats {
    health: f32,
    history: Vec<f32>,
    /// Not a typed container: written element by element
    queue: VecDeque<f32>,
    scores: HashMap<String, f32>,
}

/// A Lua table, as the glue would see it.
struct Table {
    sequence: Vec<f64>,
    entries: Vec<(String, f64)>,
}

impl ArgTable for Table {
    fn len(&self) -> usize {
        self.sequence.len()
    }

    fn with_index(&self, index: usize, visit: &mut ArgVisitor<'_>) -> Result<bool, CallError> {
        match self.sequence.get(index) {
            Some(value) => visit(Arg::Float(*value)).map(|_| true),
            None => Ok(false),
        }
    }

    fn with_key(&self, _: Arg<'_>, _: &mut ArgVisitor<'_>) -> Result<bool, CallError> {
        Ok(false)
    }

    fn for_each(
        &self,
        visit: &mut dyn FnMut(Arg<'_>, Arg<'_>) -> Result<(), CallError>,
    ) -> Result<(), CallError> {
        self.entries
            .iter()
            .try_for_each(|(key, value)| visit(Arg::Str(key), Arg::Float(*value)))
    }
}

/// Keeps the last float, as a Lua push would.
#[derive(Default)]
struct Pushed(f64);

impl Sink for Pushed {
    fn unit(&mut self) {}
    fn bool(&mut self, _: bool) {}
    fn integer(&mut self, _: i64) {}
    fn float(&mut self, value: f64) {
        self.0 = value;
    }
    fn str(&mut self, _: &str) {}
    fn reference(&mut self, _: Reference) {}
    fn type_index(&mut self, _: TypeIndex) {}
    fn function(&mut self, _: Arc<dyn Callable>) {}
    fn list(
        &mut self,
        _: usize,
        _: &mut dyn FnMut(&mut dyn ListSink) -> Result<(), CallError>,
    ) -> Result<(), CallError> {
        Ok(())
    }
    fn map(
        &mut self,
        _: usize,
        _: &mut dyn FnMut(&mut dyn MapSink) -> Result<(), CallError>,
    ) -> Result<(), CallError> {
        Ok(())
    }
}

/// One benchmarked op, never inlined: a call per iteration to count by (callgrind), the same in every variant.
#[inline(never)]
fn op<T>(routine: impl FnOnce() -> T) -> T {
    routine()
}

fn benches(criterion: &mut Criterion) {
    let mut world = World::new();
    let registry = AppTypeRegistry::default();
    registry.write().register::<Stats>();
    world.insert_resource(registry.clone());
    world.insert_resource(AppScriptFunctionRegistry::default());
    let mut schema = Schema::default();
    assert!(insert_registered_types(&mut schema, &registry.read(), &mut world).is_empty());
    schema.finalize_tables();
    let reprs = ReprRegistry::default().build(&schema, &registry.read());
    let entity = world.spawn(Stats::default()).id();

    let symbol = |name: &str| MemberKey::Name(schema.symbols().symbol_of(name).unwrap());
    let (health, history, queue, scores) = (
        symbol("health"),
        symbol("history"),
        symbol("queue"),
        symbol("scores"),
    );
    let list = Table {
        sequence: (0..8).map(f64::from).collect(),
        entries: Vec::new(),
    };
    let map = Table {
        sequence: Vec::new(),
        entries: (0..4)
            .map(|key| (key.to_string(), f64::from(key)))
            .collect(),
    };
    let old_list = ScriptValue::List(
        (0..8)
            .map(|value| ScriptValue::Float(value.into()))
            .collect(),
    );
    let old_map = ScriptValue::Map(
        (0..4)
            .map(|key| (key.to_string(), ScriptValue::Float(key.into())))
            .collect(),
    );
    let ctx = FunctionCallContext::new(Language::Lua);

    let cache = WorldAccessGuard::setup_cache(&world, CurrentScriptAttachment::empty());
    WorldAccessGuard::with_static_guard(&mut world, cache, |guard| {
        let old = ReflectReference::new_component_ref::<Stats>(entity, guard.clone()).unwrap();
        let new = Reference::component::<Stats>(entity, &schema).unwrap();
        // SAFETY: the schema was built from this world
        let frame = unsafe { Frame::new(Some(guard.clone()), Some(&schema)) };
        let field = |key: MemberKey| {
            let mut field = black_box(&new).clone();
            field.field(&schema, key).unwrap();
            field
        };

        let mut group = criterion.benchmark_group("stats.health (get)");
        group.bench_function("dispatch", |bencher| {
            bencher.iter(|| {
                op(|| {
                    let member = dispatch::index_name(
                        guard.clone(),
                        std::borrow::Cow::Borrowed(black_box(&old)),
                        "health",
                        ctx.clone(),
                    )
                    .unwrap();
                    ScriptValue::from(member)
                })
            })
        });
        group.bench_function("reprs", |bencher| {
            bencher.iter(|| {
                op(|| {
                    let mut pushed = Pushed::default();
                    reprs.get(&frame, &field(health), &mut pushed).unwrap();
                    pushed.0
                })
            })
        });
        group.finish();

        let sets: [(&str, MemberKey, ScriptValue, Arg<'_>); 4] = [
            (
                "stats.health = 2",
                health,
                ScriptValue::Float(2.0),
                Arg::Float(2.0),
            ),
            (
                "stats.history = {8 floats}",
                history,
                old_list.clone(),
                Arg::Table(&list),
            ),
            (
                "stats.queue = {8 floats}",
                queue,
                old_list,
                Arg::Table(&list),
            ),
            (
                "stats.scores = {4 entries}",
                scores,
                old_map,
                Arg::Table(&map),
            ),
        ];
        let names = ["health", "history", "queue", "scores"];
        for ((label, key, old_value, new_value), name) in sets.into_iter().zip(names) {
            let mut group = criterion.benchmark_group(label);
            group.bench_function("dispatch", |bencher| {
                bencher.iter(|| {
                    op(|| {
                        dispatch::set_index(
                            guard.clone(),
                            black_box(&old).clone(),
                            ScriptValue::String(name.into()),
                            old_value.clone(),
                            ctx.clone(),
                        )
                        .unwrap()
                    })
                })
            });
            group.bench_function("reprs", |bencher| {
                bencher.iter(|| {
                    op(|| {
                        reprs
                            .set(&frame, &field(key), black_box(new_value))
                            .unwrap()
                    })
                })
            });
            group.finish();
        }
    });
    let stats = world.get::<Stats>(entity).unwrap();
    assert_eq!(
        (stats.health, stats.history.len(), stats.scores.len()),
        (2.0, 8, 4)
    );
}

criterion_group! {
    name = reprs_benches;
    config = Criterion::default().warm_up_time(std::time::Duration::from_millis(300)).measurement_time(std::time::Duration::from_secs(1));
    targets = benches
}
criterion_main!(reprs_benches);
