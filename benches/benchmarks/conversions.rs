use std::sync::Arc;

use bevy_mod_scripting::asset::Language;
use bevy_mod_scripting_bindings::{
    Arg, Callable, FromArg, InteropError, IntoCallable, IntoSink, M, R, ReflectReference,
    ScriptValue, V, WorldAccessGuard, WorldExtensions,
};
use criterion::{BatchSize, Criterion};
use script_integration_test_harness::{
    perform_benchmark_with_generator, test_functions::rand::Rng,
};
use test_utils::test_data::SimpleStruct;

use crate::LUA;

/// Writes `value` as a script value, as functions return values.
fn write(world: &WorldAccessGuard, value: impl IntoSink) -> ScriptValue {
    let script_schema = world.script_schema().unwrap();
    let frame = script_schema.frame(world.clone(), Language::Lua).unwrap();
    let mut written = ScriptValue::Unit;
    value.write(&mut written, &frame).unwrap();
    written
}

/// Reads `value` as `T`, as functions take arguments.
fn read<T: FromArg>(world: &WorldAccessGuard, value: &ScriptValue) -> T {
    let script_schema = world.script_schema().unwrap();
    let frame = script_schema.frame(world.clone(), Language::Lua).unwrap();
    let mut read = None;
    value
        .with_arg(&mut |arg: Arg<'_>| {
            read = Some(T::read(arg, &frame));
            Ok::<_, InteropError>(())
        })
        .unwrap();
    read.unwrap().unwrap()
}

/// Calls `function` with `value`: `R<T>`/`M<T>` are only parameters, read as a call reads them.
fn call(world: &WorldAccessGuard, function: &dyn Callable, value: &ScriptValue) {
    let script_schema = world.script_schema().unwrap();
    let frame = script_schema.frame(world.clone(), Language::Lua).unwrap();
    value
        .with_arg(&mut |arg: Arg<'_>| {
            function.call(&frame, &[arg].as_slice(), &mut ScriptValue::Unit)
        })
        .unwrap();
}

/// `function` resolved against the schema of `world`.
fn resolved(world: &WorldAccessGuard, function: Arc<dyn Callable>) -> Arc<dyn Callable> {
    function
        .resolve(&world.script_schema().unwrap().schema)
        .unwrap();
    function
}

/// benchmarks measuring conversion time for script values and other things, named after the Lua dialect of the build
/// since `cargo xtask bench` runs them in every build
pub fn conversion_benchmarks(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("conversions");

    perform_benchmark_with_generator(
        &format!("ScriptValue::List {LUA}"),
        &|rng, _| {
            (0..10)
                .map(|_| ScriptValue::Integer(rng.random()))
                .collect::<Vec<_>>()
        },
        &|w, i| {
            let i = write(&w, i);
            let _ = read::<Vec<ScriptValue>>(&w, &i);
        },
        &mut group,
        BatchSize::SmallInput,
    );

    perform_benchmark_with_generator(
        &format!("ScriptValue::Map {LUA}"),
        &|rng, _| {
            (0..10)
                .map(|_| {
                    (
                        rng.random::<u32>().to_string(),
                        ScriptValue::Integer(rng.random()),
                    )
                })
                .collect::<bevy_platform::collections::HashMap<_, _>>()
        },
        &|w, i| {
            let i = write(&w, i);
            let _ = read::<bevy_platform::collections::HashMap<String, ScriptValue>>(&w, &i);
        },
        &mut group,
        BatchSize::SmallInput,
    );

    perform_benchmark_with_generator(
        &format!("ScriptValue::Reference::from_into {LUA}"),
        &|rng, w| {
            let script_schema = w.script_schema().unwrap();
            ReflectReference::allocated(
                SimpleStruct {
                    foo: rng.random::<u32>() as usize,
                },
                &script_schema.schema,
            )
            .unwrap()
        },
        &|w, i| {
            let i = write(&w, i);
            let _ = read::<ReflectReference>(&w, &i);
        },
        &mut group,
        BatchSize::SmallInput,
    );

    perform_benchmark_with_generator(
        &format!("Val<T>::from_into {LUA}"),
        &|rng, _| {
            V(SimpleStruct {
                foo: rng.random::<u32>() as usize,
            })
        },
        &|w, i| {
            let v = write(&w, i);
            let _ = read::<V<SimpleStruct>>(&w, &v);
        },
        &mut group,
        BatchSize::SmallInput,
    );

    let by_ref = (|_: R<SimpleStruct>| ()).into_callable();
    perform_benchmark_with_generator(
        &format!("Ref<T>::from {LUA}"),
        &|rng, w| {
            let value = write(
                &w,
                V(SimpleStruct {
                    foo: rng.random::<u32>() as usize,
                }),
            );
            (value, resolved(&w, by_ref.clone()))
        },
        &|w, (value, function)| call(&w, &*function, &value),
        &mut group,
        BatchSize::SmallInput,
    );

    let by_mut = (|_: M<SimpleStruct>| ()).into_callable();
    perform_benchmark_with_generator(
        &format!("Mut<T>::from {LUA}"),
        &|rng, w| {
            let value = write(
                &w,
                V(SimpleStruct {
                    foo: rng.random::<u32>() as usize,
                }),
            );
            (value, resolved(&w, by_mut.clone()))
        },
        &|w, (value, function)| call(&w, &*function, &value),
        &mut group,
        BatchSize::SmallInput,
    );
}
