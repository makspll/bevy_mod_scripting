//! The functions scripts call: registered by plugins into [`AppScriptFunctionRegistry`], then frozen into
//! [`ScriptSchema`] with the schema they're resolved against.

use bevy_ecs::{
    reflect::AppTypeRegistry,
    resource::Resource,
    world::{World, WorldId},
};
use bevy_mod_scripting_call::{
    CallError, Frame, FunctionRegistry, Functions, RegisteredFunction, RegistryError, ReprRegistry,
    Reprs,
};
use bevy_mod_scripting_schema::{Schema, sources::reflection::insert_registered_types};
use bevy_mod_scripting_value::ScriptValue;
use bevy_mod_scripting_world::WorldGuard;
use parking_lot::{RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::sync::Arc;

/// Functions registered by plugins, until they're frozen into the [`ScriptSchema`].
#[derive(Resource, Clone, Default)]
pub struct AppScriptFunctionRegistry(Arc<RwLock<FunctionRegistry>>);

impl AppScriptFunctionRegistry {
    /// The registry.
    pub fn read(&self) -> RwLockReadGuard<'_, FunctionRegistry> {
        self.0.read()
    }

    /// The registry, to change.
    pub fn write(&self) -> RwLockWriteGuard<'_, FunctionRegistry> {
        self.0.write()
    }
}

/// The value types scripts copy instead of referencing, see [`ReprRegistry`]. Plugins add theirs before the freeze.
#[derive(Resource, Clone)]
pub struct AppReprRegistry(Arc<RwLock<ReprRegistry>>);

impl Default for AppReprRegistry {
    fn default() -> Self {
        let mut registry = ReprRegistry::default();
        registry.register_value::<ScriptValue>();
        Self(Arc::new(RwLock::new(registry)))
    }
}

impl AppReprRegistry {
    /// The registry, to change.
    pub fn write(&self) -> RwLockWriteGuard<'_, ReprRegistry> {
        self.0.write()
    }
}

/// What scripts see of the app, built once when the scripting plugins finish: the schema of every reflected type,
/// how values cross into scripts, and the functions, resolved against the schema.
#[derive(Resource, Clone)]
pub struct ScriptSchema {
    /// Every reflected type's table
    pub schema: Arc<Schema>,
    /// How values of each type cross into scripts
    pub reprs: Arc<Reprs>,
    /// The functions scripts call
    pub functions: Arc<Functions>,
    /// The world the schema's component ids are from
    world_id: WorldId,
}

impl ScriptSchema {
    /// A frame for calls into `world`, with this schema and its reprs. Fails if `world` isn't the world the schema
    /// was frozen in.
    pub fn frame<'w>(&'w self, world: WorldGuard<'w>) -> Result<Frame<'w>, CallError> {
        if world.as_unsafe_world_cell()?.id() != self.world_id {
            return Err(CallError::OtherSchema);
        }
        // SAFETY: the schema was built from this world, checked above
        Ok(unsafe { Frame::new(Some(world), Some(&self.schema)) }.with_reprs(&self.reprs))
    }

    /// Builds the [`ScriptSchema`] from the type registry and the [`AppScriptFunctionRegistry`], unless it's built
    /// already. Returns what couldn't be registered as it was meant to: types reflected wrongly, functions whose
    /// types have no table.
    pub fn freeze(world: &mut World) -> Vec<String> {
        if world.contains_resource::<ScriptSchema>() {
            return Vec::new();
        }
        let type_registry = world.get_resource_or_init::<AppTypeRegistry>().clone();
        let type_registry = type_registry.read();
        let mut schema = Schema::default();
        let mut errors: Vec<String> = insert_registered_types(&mut schema, &type_registry, world)
            .into_iter()
            .map(|error| error.to_string())
            .collect();
        let registry = std::mem::take(
            &mut *world
                .get_resource_or_init::<AppScriptFunctionRegistry>()
                .write(),
        );
        let (functions, function_errors) = registry.freeze(&mut schema);
        errors.extend(function_errors.into_iter().map(|error| error.to_string()));
        let reprs = world
            .get_resource_or_init::<AppReprRegistry>()
            .0
            .read()
            .build(&schema, &type_registry);
        world.insert_resource(ScriptSchema {
            schema: Arc::new(schema),
            reprs: Arc::new(reprs),
            functions: Arc::new(functions),
            world_id: world.id(),
        });
        errors
    }

    /// Registers `function`: into the [`AppScriptFunctionRegistry`] before the freeze, appended to the frozen
    /// functions after it (a name can't be replaced then).
    pub fn register_function(
        world: &mut World,
        function: RegisteredFunction,
    ) -> Result<(), RegistryError> {
        match world.get_resource_mut::<ScriptSchema>() {
            Some(mut frozen) => {
                let frozen = &mut *frozen;
                Arc::make_mut(&mut frozen.functions)
                    .append(function, &frozen.schema)
                    .map(|_| ())
            }
            None => {
                world
                    .get_resource_or_init::<AppScriptFunctionRegistry>()
                    .write()
                    .insert(function);
                Ok(())
            }
        }
    }
}
