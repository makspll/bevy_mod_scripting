use std::{
    alloc::Layout,
    collections::{HashMap, HashSet},
};

use bevy_app::{App, ScheduleRunnerPlugin, TaskPoolPlugin};
use bevy_diagnostic::FrameCountPlugin;
use bevy_log::LogPlugin;
use bevy_time::TimePlugin;

use ::{
    bevy_asset::{Asset, AssetApp, AssetPlugin},
    bevy_diagnostic::DiagnosticsPlugin,
    bevy_ecs::{component::*, prelude::*, reflect::ReflectBundle, world::World},
    bevy_reflect::{prelude::*, *},
};

/// Test component with Reflect and ReflectComponent registered
#[derive(Component, Reflect, PartialEq, Eq, Debug)]
#[reflect(Component)]
pub struct TestComponent {
    pub strings: Vec<String>,
}

impl TestComponent {
    pub fn init() -> Self {
        Self {
            strings: vec!["Initial".to_string(), "Value".to_string()],
        }
    }
}

/// Test component with Reflect and ReflectComponent registered
#[derive(Resource, Reflect, PartialEq, Eq, Debug, Hash)]
#[reflect(Resource)]
pub struct SimpleType {
    pub inner: String,
}

impl SimpleType {
    pub fn init() -> Self {
        Self {
            inner: String::from("initial"),
        }
    }
}

#[derive(Asset, Reflect, PartialEq, Debug, Clone)]
pub struct TestAsset {
    pub value: i32,
    pub name: String,
}

impl TestAsset {
    pub fn new(value: i32, name: String) -> Self {
        Self { value, name }
    }
}

#[derive(Component, Reflect, PartialEq, Eq, Debug, Default)]
#[reflect(Component)]
pub struct GenericComponent<T: Default> {
    pub value: T,
}

impl GenericComponent<String> {
    pub fn init() -> Self {
        Self {
            value: "Initial Value".to_string(),
        }
    }
}

/// Test Resource with Reflect and ReflectResource registered
#[derive(Resource, Reflect, Default, PartialEq, Eq, Debug, Clone)]
#[reflect(Resource)]
pub struct TestResource {
    pub bytes: Vec<u8>,
}

impl TestResource {
    pub fn init() -> Self {
        Self {
            bytes: vec![0, 1, 2, 3, 4, 5],
        }
    }
}

/// Resource with Reflect and ReflectDefault registered but no ReflectResource
#[derive(Resource, Reflect, PartialEq, Eq, Debug)]
#[reflect(Default)]
pub struct ResourceWithDefault(pub String);

impl Default for ResourceWithDefault {
    fn default() -> Self {
        Self(String::from("Default"))
    }
}

impl ResourceWithDefault {
    pub fn init() -> Self {
        Self(String::from("Initial Value"))
    }
}

/// Component with Reflect and ReflectFromWorld registered but no ReflectComponent
#[derive(Reflect, Component, PartialEq, Debug)]
#[reflect(FromWorld)]
pub struct CompWithFromWorld(pub String);

impl Default for CompWithFromWorld {
    fn default() -> Self {
        Self(String::from("Default"))
    }
}

impl CompWithFromWorld {
    pub fn init() -> Self {
        Self(String::from("Initial Value"))
    }
}

/// Component with Reflect and ReflectDefault but no ReflectComponent
#[derive(Component, Reflect, PartialEq, Eq, Debug)]
#[reflect(Default)]
pub struct CompWithDefault(pub String);

impl CompWithDefault {
    pub fn init() -> Self {
        Self(String::from("Initial Value"))
    }
}

impl Default for CompWithDefault {
    fn default() -> Self {
        Self(String::from("Default"))
    }
}

#[derive(Component, Reflect, PartialEq, Eq, Debug)]
#[reflect(Component, Default)]
pub struct CompWithDefaultAndComponentData(pub String);
impl Default for CompWithDefaultAndComponentData {
    fn default() -> Self {
        Self(String::from("Default"))
    }
}

impl CompWithDefaultAndComponentData {
    pub fn init() -> Self {
        Self(String::from("Initial Value"))
    }
}

#[derive(Component, Reflect, PartialEq, Eq, Debug)]
#[reflect(Component, FromWorld)]
pub struct CompWithFromWorldAndComponentData(pub String);
impl Default for CompWithFromWorldAndComponentData {
    fn default() -> Self {
        Self(String::from("Default"))
    }
}

impl CompWithFromWorldAndComponentData {
    pub fn init() -> Self {
        Self(String::from("Initial Value"))
    }
}

#[derive(Resource, Reflect, PartialEq, Debug)]
#[reflect(Resource)]
pub struct TestResourceWithVariousFields {
    pub string: String,
    pub usize: usize,
    pub int: i32,
    pub float: f32,
    pub bool: bool,
    pub vec_usize: Vec<usize>,
    pub string_map: HashMap<String, String>,
    pub usize_map: HashMap<usize, String>,
    pub string_set: HashSet<String>,
    pub simple_type_map: HashMap<SimpleType, String>,
    /// No `ReflectFromPtr`: reached by reflection
    pub mixed_tuple: (u32, String),
    /// Given a `ReflectFromPtr` when the schema is built
    pub string_array: [String; 2],
}

impl TestResourceWithVariousFields {
    pub fn init() -> Self {
        Self {
            string: "Initial Value".to_string(),
            usize: 22,
            int: 42,
            float: 69.0,
            bool: true,
            vec_usize: vec![1, 2, 3, 4, 5],
            string_map: HashMap::from_iter(vec![
                (String::from("foo"), String::from("bar")),
                (String::from("zoo"), String::from("zed")),
            ]),
            usize_map: HashMap::default(),
            string_set: HashSet::from_iter(vec![
                String::from("foo"),
                String::from("bar"),
                String::from("zoo"),
                String::from("zed"),
            ]),
            simple_type_map: HashMap::from_iter(vec![
                (
                    SimpleType {
                        inner: String::from("foo"),
                    },
                    String::from("bar"),
                ),
                (
                    SimpleType {
                        inner: String::from("zoo"),
                    },
                    String::from("zed"),
                ),
            ]),
            mixed_tuple: (1, String::from("one")),
            string_array: [String::from("foo"), String::from("bar")],
        }
    }
}

#[derive(Component, Reflect, PartialEq, Eq, Debug, Default)]
#[reflect(Component, Default)]
pub struct UnitStruct;

impl UnitStruct {
    pub fn init() -> Self {
        Self
    }
}

#[derive(Component, Reflect, PartialEq, Eq, Debug, Default)]
#[reflect(Component, Default)]
pub struct SimpleStruct {
    pub foo: usize,
}

impl SimpleStruct {
    pub fn init() -> Self {
        Self { foo: 42 }
    }
}

#[derive(Component, Reflect, PartialEq, Eq, Debug, Default)]
#[reflect(Component, Default)]
pub struct SimpleTupleStruct(pub usize);

impl SimpleTupleStruct {
    pub fn init() -> Self {
        Self(42)
    }
}

#[derive(Component, Reflect, PartialEq, Eq, Debug, Default)]
#[reflect(Component, Default)]
pub enum SimpleEnum {
    Struct {
        foo: usize,
    },
    TupleStruct(usize),
    #[default]
    Unit,
}

impl SimpleEnum {
    pub fn init() -> Self {
        Self::Struct { foo: 42 }
    }
}

pub(crate) const TEST_COMPONENT_ID_START: usize = 20;
pub(crate) const TEST_ENTITY_ID_START: u32 = 9;

pub trait GetTestComponentId {
    fn test_component_id() -> ComponentId;
}

pub trait GetTestEntityId {
    fn test_entity_id() -> Entity;
}

/// Bundle with Reflect and ReflectBundle registered, containing a nested bundle
#[derive(Bundle, Reflect, Default)]
#[reflect(Bundle, Default)]
pub struct TestBundle {
    pub comp: CompWithDefaultAndComponentData,
    pub nested: TestNestedBundle,
}

/// Bundle nested inside [`TestBundle`]
#[derive(Bundle, Reflect, Default)]
#[reflect(Bundle, Default)]
pub struct TestNestedBundle {
    pub simple: SimpleStruct,
}

pub trait EnumerateTestComponents {
    fn enumerate_test_components() -> Vec<(&'static str, ComponentId, Option<Entity>)>;
}

macro_rules! impl_test_component_ids {
    ([$($comp_type:ty => $comp_id:expr),* $(,)?], [$($res_type:ty => $res_id:expr),* $(,)?]) => {
        $(
            impl GetTestComponentId for $comp_type {
                fn test_component_id() -> ComponentId {
                    ComponentId::new(TEST_COMPONENT_ID_START + $comp_id)
                }
            }

            impl GetTestEntityId for $comp_type {
                fn test_entity_id() -> Entity {
                    Entity::from_raw_u32(TEST_ENTITY_ID_START + $comp_id).unwrap()
                }
            }
        )*
        $(
            impl GetTestComponentId for $res_type {
                fn test_component_id() -> ComponentId {
                    ComponentId::new(TEST_COMPONENT_ID_START + $res_id)
                }
            }
        )*

        pub(crate) fn init_all_components(world: &mut World, registry: &mut TypeRegistry) {
            $(
                // world
                //     .components()
                //     .iter_registered()
                //     .for_each(|c| println!("--> {:?}", c));
                world.register_component::<$comp_type>();
                registry.register::<$comp_type>();
                let registered_id = world.component_id::<$comp_type>().unwrap().index();
                assert_eq!(registered_id, TEST_COMPONENT_ID_START + $comp_id, "Test setup failed. Did you register components before running setup_world?: {}", stringify!($comp_type));
                let entity = world.spawn(<$comp_type>::init()).id();
                assert_eq!(entity.index().index(), TEST_ENTITY_ID_START + $comp_id, "Test setup failed. Did you spawn entities before running setup_world?: {}", stringify!($comp_type));
                assert_eq!(entity.generation(), bevy_ecs::entity::EntityGeneration::FIRST, "Test setup failed. Did you spawn entities before running setup_world?: {}", stringify!($comp_type));
            )*
            $(
                world.insert_resource::<$res_type>(<$res_type>::init());
                registry.register::<$res_type>();
                let registered_id = world.components().get_id(std::any::TypeId::of::<$res_type>()).unwrap().index();
                assert_eq!(registered_id, TEST_COMPONENT_ID_START + $res_id, "Test setup failed. Did you register components before running setup_world?: {}", stringify!($res_type));
            )*
        }

        /// Registers the types of the test components and resources, without touching a world.
        pub(crate) fn register_all_types(registry: &mut TypeRegistry) {
            $(registry.register::<$comp_type>();)*
            $(registry.register::<$res_type>();)*
        }

        impl EnumerateTestComponents for World {
            fn enumerate_test_components() -> Vec<(&'static str, ComponentId, Option<Entity>)> {
                vec![
                    $(
                        (std::any::type_name::<$comp_type>(), <$comp_type as GetTestComponentId>::test_component_id(), Some(<$comp_type as GetTestEntityId>::test_entity_id()))
                    ),*
                    $(
                        ,(std::any::type_name::<$res_type>(), <$res_type as GetTestComponentId>::test_component_id(), None)
                    )*

                ]
            }
        }
    };
}

impl_test_component_ids!([
        TestComponent => 0,
        CompWithFromWorld => 1,
        CompWithDefault => 2,
        CompWithDefaultAndComponentData => 3,
        CompWithFromWorldAndComponentData => 4,
        UnitStruct => 5,
        SimpleStruct => 6,
        SimpleTupleStruct => 7,
        SimpleEnum => 8,
        GenericComponent<String> => 9,
    ],
    [
        TestResource => 10,
        ResourceWithDefault => 11,
        TestResourceWithVariousFields => 12,
        SimpleType => 13
    ]
);

fn init_world<F: FnOnce(&mut World, &mut TypeRegistry)>(world: &mut World, init: F) {
    let type_registry = world.get_resource_or_init::<AppTypeRegistry>().clone();
    let mut type_registry_guard = type_registry.0.write();

    // bevy now spawns an ineternal component `bevy_ecs::event::EventWrapperComponent<bevy_ecs::archetype::ArchetypeCreated>`
    // when an entity with a component is inserted :shrug:, make that happen early
    #[derive(Component)]
    pub struct Dummy;
    world.register_component::<Dummy>();
    world.spawn((Dummy,));

    if world.components().len() > TEST_COMPONENT_ID_START {
        panic!("world has more components than the first test component ID requires")
    }

    if world.entities().len() > TEST_ENTITY_ID_START {
        panic!("world has more entities than the first test component ID requires")
    }

    while world.components().len() < TEST_COMPONENT_ID_START {
        unsafe {
            world.register_component_with_descriptor(ComponentDescriptor::new_with_layout(
                format!("Filler{}", world.components().len()),
                StorageType::Table,
                Layout::new::<usize>(),
                None,
                true,
                false,
                ComponentCloneBehavior::Default,
                None,
            ))
        };
    }

    while world.entities().len() < TEST_ENTITY_ID_START {
        world.spawn_empty();
    }

    init_all_components(world, &mut type_registry_guard);
    type_registry_guard.register::<TestBundle>();
    type_registry_guard.register::<TestNestedBundle>();
    init(world, &mut type_registry_guard);
}

/// Registers the test types (components, resources, bundles and the asset) on an app that already has the asset plugin,
/// for tooling that only needs to know about them, i.e. generating declarations. Does not set up the test world.
pub fn register_test_types(app: &mut App) {
    {
        let registry = app
            .world_mut()
            .get_resource_or_init::<AppTypeRegistry>()
            .clone();
        let mut registry = registry.0.write();
        register_all_types(&mut registry);
        registry.register::<TestBundle>();
        registry.register::<TestNestedBundle>();
    }
    app.init_asset::<TestAsset>();
    app.register_asset_reflect::<TestAsset>();
}

fn setup_app<F: FnOnce(&mut World, &mut TypeRegistry)>(init: F) -> App {
    let mut app = App::new();
    let world = app.world_mut();

    init_world(world, init);
    app
}

/// Initializes a default world with a set of test components and resources with various properties and implemantations.
pub fn setup_world<F: FnOnce(&mut World, &mut TypeRegistry)>(init: F) -> World {
    let mut world = World::default();
    init_world(&mut world, init);
    world
}

/// Initializes a headless app with the standard testing setup and the given plugin.
pub fn setup_integration_test<F: FnOnce(&mut World, &mut TypeRegistry)>(init: F) -> App {
    // first setup all normal test components and resources
    let mut app = setup_app(init);

    let log_level =
        std::env::var("RUST_LOG").unwrap_or_else(|_| "bevy_mod_scripting_core=debug".to_string());

    // the default asset source on android reads the apk's assets, which only exist in a bevy app, the tests
    // read them from the file system like everywhere else
    #[cfg(target_os = "android")]
    app.register_asset_source(
        bevy_asset::io::AssetSourceId::Default,
        bevy_asset::io::AssetSourceBuilder::new(|| {
            Box::new(bevy_asset::io::file::FileAssetReader::new("assets"))
        }),
    );

    app.add_plugins((
        TaskPoolPlugin::default(),
        FrameCountPlugin,
        TimePlugin,
        ScheduleRunnerPlugin::default(),
        AssetPlugin::default(),
        DiagnosticsPlugin,
        LogPlugin {
            filter: log_level,
            ..Default::default()
        },
    ));

    app.init_asset::<TestAsset>();
    app.register_asset_reflect::<TestAsset>();

    app
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn setup_works() {
        setup_world(|_, _| {});
    }
}
