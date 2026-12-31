//! The functions scripts call: registered by plugins into [`AppScriptFunctionRegistry`], then frozen into
//! [`ScriptSchema`] with the schema they're resolved against.

use bevy_ecs::{
    reflect::AppTypeRegistry,
    resource::Resource,
    world::{World, WorldId},
};
use bevy_mod_scripting_asset::Language;
use bevy_mod_scripting_call::{
    Frame, FunctionGroup, FunctionRegistry, Functions, InteropError, RegisteredFunction,
    RegistryError, ReprRegistry, Reprs,
};
use bevy_mod_scripting_schema::{Schema, sources::reflection::insert_registered_types};
use bevy_mod_scripting_value::ScriptValue;
use bevy_mod_scripting_world::{CachedRegistry, WorldGuard};
use bevy_reflect::{Reflect, ReflectFromPtr, TypeRegistry};
use std::{any::TypeId, sync::Arc};

use crate::{AppScriptNamespaceMembers, ScriptTypeCatalogue, ScriptTypeFilter};

/// Functions registered by plugins, until they're frozen into the [`ScriptSchema`].
#[derive(Resource, Default)]
pub struct AppScriptFunctionRegistry(pub FunctionRegistry);

/// The value types scripts copy instead of referencing, see [`ReprRegistry`]. Plugins add theirs before the freeze.
#[derive(Resource)]
pub struct AppReprRegistry(pub ReprRegistry);

impl Default for AppReprRegistry {
    fn default() -> Self {
        let mut registry = ReprRegistry::default();
        registry.register_value::<ScriptValue>();
        Self(registry)
    }
}

/// What scripts see of the app: the schema of every reflected type, how values cross into scripts, and the functions,
/// resolved against the schema. Built once by [`Self::freeze`], in the `FreezeScriptSchema` schedule, before every other
/// startup schedule.
#[derive(Resource, Clone)]
pub struct ScriptSchema {
    /// Every reflected type's table
    pub schema: Arc<Schema>,
    /// How values of each type cross into scripts
    pub reprs: Arc<Reprs>,
    /// The functions scripts call
    pub functions: Arc<Functions>,
    /// The Rust types scripts import, by namespace
    pub types: Arc<ScriptTypeCatalogue>,
    /// The values registered into namespaces from Rust. Here so any script system can import them, not just ones with
    /// access to the resource
    pub namespace_members: AppScriptNamespaceMembers,
    /// The world the schema's component ids are from
    world_id: WorldId,
}

impl ScriptSchema {
    /// A frame for calls from `language` into `world`, with this schema and its reprs. Fails if `world` isn't the
    /// world the schema was frozen in.
    pub fn frame<'w>(
        &'w self,
        world: WorldGuard<'w>,
        language: Language,
    ) -> Result<Frame<'w>, InteropError> {
        if world.as_unsafe_world_cell()?.id() != self.world_id {
            return Err(InteropError::OtherSchema);
        }
        // SAFETY: the schema was built from this world, checked above
        Ok(unsafe { Frame::new(Some(world), Some(&self.schema)) }
            .with_reprs(&self.reprs)
            .with_language(language))
    }

    /// Builds the [`ScriptSchema`] from the type registry and the [`AppScriptFunctionRegistry`], unless it's built
    /// already. Returns what couldn't be registered as it was meant to: types reflected wrongly, functions whose
    /// types have no table.
    pub fn freeze(world: &mut World) -> Vec<String> {
        if world.contains_resource::<ScriptSchema>() {
            return Vec::new();
        }
        let type_registry = world.get_resource_or_init::<AppTypeRegistry>().clone();
        insert_missing_reflect_from_ptr(&mut type_registry.write());
        let type_registry = type_registry.read();
        let mut schema = Schema::default();
        let mut errors: Vec<String> = insert_registered_types(&mut schema, &type_registry, world)
            .into_iter()
            .map(|error| error.to_string())
            .collect();
        let registry =
            std::mem::take(&mut world.get_resource_or_init::<AppScriptFunctionRegistry>().0);
        let (functions, function_errors) = registry.freeze(&mut schema, &type_registry);
        errors.extend(function_errors.into_iter().map(|error| error.to_string()));
        let reprs = world
            .get_resource_or_init::<AppReprRegistry>()
            .0
            .build(&schema, &type_registry);
        let filter = world
            .get_resource::<ScriptTypeFilter>()
            .map_or((|_| true) as fn(&_) -> bool, |filter| filter.0);
        let types = ScriptTypeCatalogue::build(&schema, &type_registry, filter);
        let namespace_members = world
            .get_resource_or_init::<AppScriptNamespaceMembers>()
            .clone();
        world.insert_resource(ScriptSchema {
            schema: Arc::new(schema),
            reprs: Arc::new(reprs),
            functions: Arc::new(functions),
            types: Arc::new(types),
            namespace_members,
            world_id: world.id(),
        });
        errors
    }

    /// Registers `function` into the [`AppScriptFunctionRegistry`]. Fails after the freeze, which runs in the
    /// `FreezeScriptSchema` schedule, before every other startup schedule: register functions while the app is built (in a
    /// plugin's `build` or `finish`).
    pub fn register_function(
        world: &mut World,
        function: RegisteredFunction,
    ) -> Result<(), RegistryError> {
        if world.contains_resource::<ScriptSchema>() {
            return Err(RegistryError::Frozen(function.name));
        }
        world
            .get_resource_or_init::<AppScriptFunctionRegistry>()
            .0
            .insert(function);
        Ok(())
    }

    /// Registers the [`FunctionGroup`] named by `marker` into the [`AppScriptFunctionRegistry`]. Fails after the
    /// freeze, as [`ScriptSchema::register_function`].
    pub fn register_group(
        world: &mut World,
        marker: TypeId,
        group: FunctionGroup,
    ) -> Result<(), RegistryError> {
        if world.contains_resource::<ScriptSchema>() {
            return Err(RegistryError::Frozen(group.name));
        }
        world
            .get_resource_or_init::<AppScriptFunctionRegistry>()
            .0
            .register_group(marker, group);
        Ok(())
    }
}

/// Gives the registered tuples and arrays of common primitives the `ReflectFromPtr` Bevy doesn't, so they're reached by
/// offset, and can be the root of a reference. Others in a field are reached by reflection.
///
/// Remove once this is fixed: <https://github.com/bevyengine/bevy/issues/27001>
fn insert_missing_reflect_from_ptr(type_registry: &mut TypeRegistry) {
    fn insert<T: Reflect>(type_registry: &mut TypeRegistry) {
        // only what the app registered: registering all of them would add their tables to every schema
        if let Some(registration) = type_registry.get_mut(TypeId::of::<T>())
            && !registration.contains::<ReflectFromPtr>()
        {
            registration.register_type_data::<ReflectFromPtr, T>();
        }
    }
    macro_rules! insert_for {
        ($($primitive:ty),*) => {$(
            insert::<($primitive, $primitive)>(type_registry);
            insert::<($primitive, $primitive, $primitive)>(type_registry);
            insert::<($primitive, $primitive, $primitive, $primitive)>(type_registry);
            insert::<[$primitive; 2]>(type_registry);
            insert::<[$primitive; 3]>(type_registry);
            insert::<[$primitive; 4]>(type_registry);
        )*};
    }
    insert_for!(
        bool, u8, u16, u32, u64, usize, i8, i16, i32, i64, isize, f32, f64, String
    );
}

/// Cached in the world guard once frozen, see [`crate::WorldExtensions::script_schema`].
impl CachedRegistry for ScriptSchema {
    const SLOT: usize = 0;
}
