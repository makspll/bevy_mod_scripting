use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use ::{
    bevy_app::App,
    bevy_asset::Assets,
    bevy_ecs::{
        change_detection::Mut, component::Component, entity::Entity, reflect::ReflectComponent,
        resource::Resource, schedule::Schedules, world::World,
    },
    bevy_reflect::Reflect,
};
use bevy_mod_scripting_bindings::{
    Arg, Callable, FunctionCallContext, InteropError, R, ReflectReference, ScriptValue, TypeIndex,
    V, WorldExtensions, function::namespace::NamespaceBuilder, globals::core::WORLD_NAMESPACE,
};
use bevy_system_reflection::{ReflectSchedule, ReflectSystemGraph};
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha12Rng;
use test_utils::test_data::{EnumerateTestComponents, TestAsset};

// lazy lock rng state
pub static RNG: std::sync::LazyLock<Mutex<ChaCha12Rng>> = std::sync::LazyLock::new(|| {
    let seed = [42u8; 32];
    Mutex::new(ChaCha12Rng::from_seed(seed))
});

pub use rand;

/// A reflected type which is neither a component nor a resource.
#[derive(Reflect)]
struct MockType;

/// A component no entity ever has.
#[derive(Reflect, Component)]
#[reflect(Component)]
struct MockComponent;

/// A resource never inserted, without `ReflectResource`.
#[derive(Reflect, Resource)]
struct MockResource;

/// Marks the functions of the `test_utils` namespace.
enum TestUtils {}

/// The type index of `T`.
fn type_index<T: 'static>(ctxt: FunctionCallContext) -> Result<TypeIndex, InteropError> {
    ctxt.schema()?
        .type_index_of(std::any::TypeId::of::<T>())
        .ok_or(InteropError::NoTypeTable(std::any::type_name::<T>()))
}

pub fn register_test_functions(app: &mut App) {
    app.register_type::<MockType>()
        .register_type::<MockComponent>()
        .register_type::<MockResource>();
    let world = app.world_mut();
    world.register_component::<MockComponent>();
    world.register_component::<MockResource>();
    NamespaceBuilder::<World>::in_namespace(world, WORLD_NAMESPACE)
        .register("_get_mock_type", type_index::<MockType>)
        .register("_get_mock_component_type", type_index::<MockComponent>)
        .register("_get_mock_resource_type", type_index::<MockResource>)
        .register("_sleep", |time: f64| {
            std::thread::sleep(std::time::Duration::from_secs_f64(time));
        })
        .register(
            "_get_entity_with_test_component",
            |_s: FunctionCallContext, name: String| {
                World::enumerate_test_components()
                    .iter()
                    .find(|(n, _, _)| n.contains(&name))
                    .map(|(_, _, c)| V(c.unwrap_or(Entity::from_raw_u32(9999).unwrap())))
            },
        )
        .register(
            "_archetype_of",
            |s: FunctionCallContext, entity: V<Entity>| {
                let world = s.world()?;
                world
                    .with_world_access(|world| {
                        world
                            .get_entity(*entity)
                            .map(|entity| entity.archetype().id().index())
                            .ok()
                    })?
                    .ok_or_else(|| InteropError::string(format!("missing entity: {}", *entity)))
            },
        )
        .register(
            "_assert_system_runs_before",
            |s: FunctionCallContext,
             schedule: R<ReflectSchedule>,
             before: String,
             after: String| {
                assert_on_schedule_graph(
                    &s,
                    &schedule,
                    format!("Expected `{before}` to run before `{after}`"),
                    |graph| graph.system_runs_before(&before, &after),
                )
            },
        )
        .register(
            "_assert_systems_run_in_parallel",
            |s: FunctionCallContext, schedule: R<ReflectSchedule>, a: String, b: String| {
                assert_on_schedule_graph(
                    &s,
                    &schedule,
                    format!("Expected `{a}` and `{b}` to have no ordering between them"),
                    |graph| graph.systems_run_in_parallel(&a, &b),
                )
            },
        )
        .register(
            "_assert_throws",
            |s: FunctionCallContext, f: Arc<dyn Callable>, reg: String| {
                let no_args: &[Arg] = &[];
                let result = f.call(s.frame(), &no_args, &mut ScriptValue::Unit);
                let err = match result {
                    Ok(_) => {
                        return Err(InteropError::str(
                            "Expected function to throw error, but it did not.",
                        ));
                    }
                    Err(e) => format!("{e}"),
                };

                let regex = regex::Regex::new(&reg).unwrap();
                if regex.is_match(&err) {
                    Ok(())
                } else {
                    Err(InteropError::string(format!(
                        "Expected error message to match the regex: \n{}\n\nBut got:\n{}",
                        regex.as_str(),
                        err
                    )))
                }
            },
        );

    // helpers of the script tests, `import_namespace("test_utils").noop()`
    NamespaceBuilder::<TestUtils>::in_namespace(world, "test_utils")
        .register("_make_invalid_entity", |_s: FunctionCallContext| {
            V(Entity::from_raw_u32(u32::MAX - 2).unwrap())
        })
        .register("_make_placeholder_entity", |_s: FunctionCallContext| {
            V(Entity::PLACEHOLDER)
        })
        .register(
            "_entity_from_index",
            |_s: FunctionCallContext, index: u32| V(Entity::from_raw_u32(index).unwrap()),
        )
        .register("global_hello_world", || String::from("hi!"))
        .register("random", |start: Option<u32>, end: Option<u32>| {
            let start = start.unwrap_or(0);
            let end = end.unwrap_or(1);
            let mut rng = RNG.lock().unwrap();
            rng.random_range::<u32, _>(start..=end)
        })
        .register("random_int", |start: Option<i32>, end: Option<i32>| {
            let start = start.unwrap_or(0);
            let end = end.unwrap_or(1);
            let mut rng = RNG.lock().unwrap();
            rng.random_range::<i32, _>(start..=end)
        })
        .register("reseed", || {
            let seed = [42u8; 32];
            let mut rng = RNG.lock().unwrap();
            *rng = ChaCha12Rng::from_seed(seed);
        })
        .register("make_hashmap", |map: HashMap<String, usize>| map)
        // identity functions over lists, used to check list order survives the script -> rust -> script round trip
        .register("make_vec_i64", |vec: Vec<i64>| vec)
        .register("make_vec_string", |vec: Vec<String>| vec)
        .register("make_vec_entity", |vec: Vec<V<Entity>>| vec)
        .register("noop", || {})
        .register(
            "noop_4_args",
            |_a: ScriptValue, _b: ScriptValue, _c: ScriptValue, _d: ScriptValue| {},
        )
        .register("into_script_function", |f: Arc<dyn Callable>| f)
        .register(
            "assert_str_eq",
            |s1: String, s2: String, reason: Option<String>| {
                pretty_assertions::assert_eq!(
                    s1.trim(),
                    s2.trim(),
                    "Reason Provided: {}",
                    reason.unwrap_or_default()
                )
            },
        )
        .register(
            "create_test_asset",
            |s: FunctionCallContext,
             value: i32,
             name: String|
             -> Result<ReflectReference, InteropError> {
                let world = s.world()?;
                let test_asset = TestAsset::new(value, name);
                let handle = world.with_resource_mut(|mut assets: Mut<Assets<TestAsset>>| {
                    assets.add(test_asset)
                })?;
                s.allocate(Box::new(handle))
            },
        );
}

/// Builds the system graph of the given schedule, and asserts the given check holds on it
fn assert_on_schedule_graph(
    ctx: &FunctionCallContext,
    schedule: &ReflectSchedule,
    failure_message: String,
    check: impl FnOnce(&ReflectSystemGraph) -> Result<bool, String>,
) -> Result<(), InteropError> {
    let world = ctx.world()?;
    let holds = world.with_resource(|schedules: &Schedules| {
        let sched = schedules
            .get(*schedule.label())
            .ok_or_else(|| InteropError::missing_schedule(schedule.identifier()))?;
        check(&bevy_system_reflection::schedule_to_reflect_graph(sched))
            .map_err(InteropError::string)
    })??;
    if holds {
        Ok(())
    } else {
        Err(InteropError::string(format!(
            "{failure_message} in schedule `{}`",
            schedule.identifier()
        )))
    }
}
