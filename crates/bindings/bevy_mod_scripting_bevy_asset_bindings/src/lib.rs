//! Script bindings for bevy assets: loading, handles and adding assets.
//!
//! Every asset type has `load`, `add_asset` and `get_asset`, i.e. `Image.load(path)`, which are documented with the
//! type's own handle, i.e. `Handle<Image>`. The same functions exist on `world`, taking the asset type as an argument.

use std::any::TypeId;

use bevy_app::{App, Plugin};
use bevy_asset::{AssetServer, Handle, LoadState, ReflectAsset, ReflectHandle, UntypedHandle};
// `script_bindings` expects these in scope
use bevy_ecs::world::World;
use bevy_mod_scripting_bindings::{
    CallError, FunctionCallContext, Reference, ScriptTypeRegistration, StaticTypeRef, V,
    WorldExtensions, WorldGuard, copied_value,
    function::generics::{A, TypeOf, ValueOf},
};
use bevy_mod_scripting_derive::script_bindings;

/// Registers the asset script bindings.
#[derive(Default)]
pub struct BevyAssetBindingsPlugin;

impl Plugin for BevyAssetBindingsPlugin {
    fn finish(&self, app: &mut App) {
        let registry = app
            .world()
            .resource::<bevy_ecs::reflect::AppTypeRegistry>()
            .clone();
        bevy_mod_scripting_bindings::set_crate_script_namespaces(
            &mut registry.write(),
            &["bevy_asset", "bevy_scene", "bevy_gltf"],
            "asset",
        );
    }

    fn build(&self, app: &mut App) {
        use bevy_mod_scripting_bindings::{
            ScriptSystemSetAppExt,
            function::generics::{A, GenericTypesAppExt},
        };
        app.register_script_system_set(
            "asset",
            "AssetTrackingSystems",
            bevy_asset::AssetTrackingSystems,
        )
        .register_script_system_set("asset", "AssetEventSystems", bevy_asset::AssetEventSystems)
        .register_generic_type::<bevy_asset::Handle<A>>(
            "asset",
            &["A"],
            "A handle to an asset of type `A`.",
        )
        .register_generic_type::<bevy_asset::AssetId<A>>(
            "asset",
            &["A"],
            "The id of an asset of type `A`.",
        )
        .register_generic_type::<bevy_asset::HandleTemplate<A>>(
            "asset",
            &["T"],
            "A template for a handle to an asset of type `T`.",
        )
        .register_generic_type::<bevy_asset::ArcMutexValue<A>>(
            "asset",
            &["T"],
            "A shared value of an asset of type `T`.",
        );
        let world = app.world_mut();
        register_world_asset_functions(world);
        register_asset_type_functions(world);
    }
}

/// The [`ReflectAsset`] type data of the asset type, or an error saying how to register it.
fn reflect_asset(world: &WorldGuard, asset_type_id: TypeId) -> Result<ReflectAsset, CallError> {
    let registry = world.type_registry();
    let registry = registry.read();
    registry
        .get_type_data::<ReflectAsset>(asset_type_id)
        .cloned()
        .ok_or_else(|| {
            CallError::str("the type is not registered as an asset, use `register_asset_reflect`")
        })
}

/// Starts loading an asset of the given type, returning a reference to its `Handle<T>`.
fn load(
    ctxt: FunctionCallContext,
    asset_type_id: TypeId,
    path: String,
) -> Result<Reference, CallError> {
    let handle = ctxt.world()?.with_resource(|asset_server: &AssetServer| {
        asset_server.load_builder().load_erased(asset_type_id, path)
    })?;
    typed_handle_reference(ctxt, asset_type_id, handle)
}

/// The asset type of a value, `None` if it's a dynamic value standing in for none.
fn asset_type_of(value: &dyn bevy_reflect::PartialReflect) -> Option<TypeId> {
    value.get_represented_type_info().map(|info| info.type_id())
}

/// Adds a reflected value as a new asset of its type, which must be `expected` if given, returning a reference to its
/// `Handle<T>`.
fn add(
    ctxt: FunctionCallContext,
    value: &Reference,
    expected: Option<TypeId>,
) -> Result<Reference, CallError> {
    let owned = copied_value(ctxt.frame(), value)?;
    let asset_type_id = asset_type_of(owned.as_ref())
        .ok_or_else(|| CallError::str("cannot determine the type of the asset value"))?;
    if expected.is_some_and(|expected| expected != asset_type_id) {
        return Err(CallError::str(
            "the value is not of the asset type it is added as",
        ));
    }
    let world = ctxt.world()?;
    let reflect_asset = reflect_asset(&world, asset_type_id)?;
    let handle = world.with_world_mut(|w| reflect_asset.add(w, owned.as_ref()))?;
    typed_handle_reference(ctxt, asset_type_id, handle)
}

/// A reference to the asset of the given type a handle points to, or `None` if there is no such asset (yet).
fn get(
    ctxt: FunctionCallContext,
    asset_type_id: TypeId,
    handle: &Reference,
) -> Result<Option<Reference>, CallError> {
    let handle = ctxt.asset_handle(handle)?;
    if handle.type_id() != asset_type_id {
        return Err(CallError::str("the handle is not of the asset type"));
    }
    let world = ctxt.world()?;
    let reflect_asset = reflect_asset(&world, asset_type_id)?;
    if !world.with_world(|w| reflect_asset.get(w, handle.id()).is_some())? {
        return Ok(None);
    }
    // SAFETY: the handle's asset type was checked above
    Ok(Some(unsafe {
        Reference::asset_by_id(handle, asset_type_id, ctxt.schema()?)?
    }))
}

#[script_bindings(
    remote,
    name = "asset_type_functions",
    bms_bindings_path = "bevy_mod_scripting_bindings"
)]
impl StaticTypeRef {
    /// Starts loading an asset of this type from a path, returning a handle to it right away.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `asset_type`: The asset type, filled in automatically.
    /// * `path`: The asset path, relative to the assets folder.
    /// Returns:
    /// * `handle`: A handle to the asset, which is loaded in the background.
    fn load(
        ctxt: FunctionCallContext,
        asset_type: TypeOf<StaticTypeRef, A>,
        path: String,
    ) -> Result<ValueOf<Handle<A>>, CallError> {
        let asset_type_id = asset_type.type_info(&ctxt.world()?)?.type_id();
        load(ctxt, asset_type_id, path).map(ValueOf::new)
    }

    /// Adds a value of this type as a new asset, returning a strong handle to it.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `asset_type`: The asset type, filled in automatically.
    /// * `value`: The asset value.
    /// Returns:
    /// * `handle`: A handle to the new asset.
    fn add_asset(
        ctxt: FunctionCallContext,
        asset_type: TypeOf<StaticTypeRef, A>,
        value: ValueOf<A>,
    ) -> Result<ValueOf<Handle<A>>, CallError> {
        let asset_type_id = asset_type.type_info(&ctxt.world()?)?.type_id();
        add(ctxt, &value.into_inner(), Some(asset_type_id)).map(ValueOf::new)
    }

    /// The asset a handle points to, or nil if it isn't loaded or added yet.
    ///
    /// Changes to the returned value change the asset.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `asset_type`: The asset type, filled in automatically.
    /// * `handle`: The handle to the asset.
    /// Returns:
    /// * `asset`: The asset, or nil.
    fn get_asset(
        ctxt: FunctionCallContext,
        asset_type: TypeOf<StaticTypeRef, A>,
        handle: ValueOf<Handle<A>>,
    ) -> Result<Option<ValueOf<A>>, CallError> {
        let asset_type_id = asset_type.type_info(&ctxt.world()?)?.type_id();
        Ok(get(ctxt, asset_type_id, &handle.into_inner())?.map(ValueOf::new))
    }
}

/// Wraps an untyped handle in a reference to a `Handle<T>`, where `T` is the asset type with `asset_type_id`.
///
/// The handle type is found through the [`ReflectHandle`] type data of the registered handle types.
fn typed_handle_reference(
    ctxt: FunctionCallContext,
    asset_type_id: TypeId,
    handle: UntypedHandle,
) -> Result<Reference, CallError> {
    let world = ctxt.world()?;
    let boxed = {
        let registry = world.type_registry();
        let registry = registry.read();
        let reflect_handle = registry
            .iter()
            .find_map(|registration| {
                registration
                    .data::<ReflectHandle>()
                    .filter(|h| h.asset_type_id() == asset_type_id)
            })
            .ok_or_else(|| {
                CallError::str(
                    "the asset type is not registered for asset reflection, use `register_asset_reflect`",
                )
            })?;
        reflect_handle.typed(handle)
    };
    ctxt.allocate(boxed)
}

#[script_bindings(
    remote,
    name = "world_asset_functions",
    bms_bindings_path = "bevy_mod_scripting_bindings",
    unregistered
)]
impl World {
    /// Starts loading an asset of the given type from a path, returning a handle to it right away.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `path`: The asset path, relative to the assets folder.
    /// * `asset_type`: The type of the asset, i.e. `bevy_mod_scripting_asset::script_asset::ScriptAsset`.
    /// Returns:
    /// * `handle`: A handle to the asset, which is loaded in the background.
    fn load_asset(
        ctxt: FunctionCallContext,
        path: String,
        asset_type: TypeOf<V<ScriptTypeRegistration>, A>,
    ) -> Result<ValueOf<Handle<A>>, CallError> {
        load(ctxt, asset_type.type_id(), path).map(ValueOf::new)
    }

    /// Whether the asset and all of its dependencies are loaded.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `handle`: The handle to the asset.
    /// Returns:
    /// * `loaded`: Whether the asset and its dependencies are loaded.
    fn is_loaded(ctxt: FunctionCallContext, handle: ValueOf<Handle<A>>) -> Result<bool, CallError> {
        let world = ctxt.world()?;
        let handle = ctxt.asset_handle(&handle)?;
        world.with_resource(|asset_server: &AssetServer| {
            asset_server.is_loaded_with_dependencies(handle.id())
        })
    }

    /// The loading state of the asset: `"NotLoaded"`, `"Loading"`, `"Loaded"` or `"Failed"`.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `handle`: The handle to the asset.
    /// Returns:
    /// * `state`: The name of the loading state.
    fn load_state(
        ctxt: FunctionCallContext,
        handle: ValueOf<Handle<A>>,
    ) -> Result<String, CallError> {
        let world = ctxt.world()?;
        let handle = ctxt.asset_handle(&handle)?;
        world.with_resource(|asset_server: &AssetServer| {
            match asset_server.load_state(handle.id()) {
                LoadState::NotLoaded => "NotLoaded",
                LoadState::Loading => "Loading",
                LoadState::Loaded => "Loaded",
                LoadState::Failed(_) => "Failed",
            }
            .to_owned()
        })
    }

    /// The path the asset was loaded from, or nil if the handle is invalid or the asset was not loaded from a path.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `handle`: The handle to the asset.
    /// Returns:
    /// * `path`: The asset path, if known.
    fn asset_path(ctxt: FunctionCallContext, handle: ValueOf<Handle<A>>) -> Option<String> {
        let world = ctxt.world().ok()?;
        let handle = ctxt.asset_handle(&handle).ok()?;
        world
            .with_resource(|asset_server: &AssetServer| {
                asset_server.get_path(handle.id()).map(|p| p.to_string())
            })
            .ok()
            .flatten()
    }

    /// Adds a value as a new asset of its type, returning a strong handle to it.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `value`: The asset value, of a type registered for asset reflection.
    /// Returns:
    /// * `handle`: A handle to the new asset.
    fn add_asset(
        ctxt: FunctionCallContext,
        value: ValueOf<A>,
    ) -> Result<ValueOf<Handle<A>>, CallError> {
        add(ctxt, &value.into_inner(), None).map(ValueOf::new)
    }
}
