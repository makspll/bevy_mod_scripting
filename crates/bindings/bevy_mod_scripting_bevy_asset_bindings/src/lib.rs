//! Script bindings for bevy assets: loading, handles and adding assets.
//!
//! Every asset type has `load`, `add_asset`, `get_asset` and `has_asset`, i.e. `Image.load(path)`, which are documented
//! with the type's own handle, i.e. `Handle<Image>`. `world` has the functions for any handle, i.e. `is_loaded`.

use std::any::TypeId;

use bevy_app::{App, Plugin};
use bevy_asset::{AssetServer, Handle, LoadState, ReflectAsset, ReflectHandle, UntypedHandle};
// `script_bindings` expects these in scope
use bevy_ecs::world::World;
use bevy_mod_scripting_bindings::{
    FunctionCallContext, InteropError, ReflectReference, TypeIndex, WorldExtensions, WorldGuard,
    copied_value,
    function::generics::{A, TypeOf, ValueOf},
    rust_type_id,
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
fn reflect_asset(world: &WorldGuard, asset_type_id: TypeId) -> Result<ReflectAsset, InteropError> {
    let registry = world.type_registry();
    let registry = registry.read();
    registry
        .get_type_data::<ReflectAsset>(asset_type_id)
        .cloned()
        .ok_or_else(|| {
            InteropError::str(
                "the type is not registered as an asset, use `register_asset_reflect`",
            )
        })
}

/// [`reflect_asset`], or an error if the app has no `Assets<T>` for the type: bevy panics on making handles without it.
fn initialized_asset(
    world: &WorldGuard,
    asset_type_id: TypeId,
) -> Result<ReflectAsset, InteropError> {
    let reflect_asset = reflect_asset(world, asset_type_id)?;
    match world.get_component_id(reflect_asset.assets_resource_type_id())? {
        Some(_) => Ok(reflect_asset),
        None => Err(InteropError::str(
            "the asset type is not initialized, use `init_asset` or add its bevy plugin",
        )),
    }
}

/// Starts loading an asset of the given type, returning a reference to its `Handle<T>`.
fn load(
    ctxt: FunctionCallContext,
    asset_type_id: TypeId,
    path: String,
) -> Result<ReflectReference, InteropError> {
    initialized_asset(&ctxt.world()?, asset_type_id)?;
    let handle = ctxt.world()?.with_resource(|asset_server: &AssetServer| {
        asset_server.load_builder().load_erased(asset_type_id, path)
    })?;
    typed_handle_reference(ctxt, asset_type_id, handle)
}

/// The asset type of a value, `None` if it's a dynamic value standing in for none.
fn asset_type_of(value: &dyn bevy_reflect::PartialReflect) -> Option<TypeId> {
    value.get_represented_type_info().map(|info| info.type_id())
}

/// Adds a reflected value as a new asset of the type `asset_type_id`, which it must be of, returning a reference to its
/// `Handle<T>`.
fn add(
    ctxt: FunctionCallContext,
    value: &ReflectReference,
    asset_type_id: TypeId,
) -> Result<ReflectReference, InteropError> {
    let owned = copied_value(ctxt.frame(), value)?;
    if asset_type_of(owned.as_ref()) != Some(asset_type_id) {
        return Err(InteropError::str(
            "the value is not of the asset type it is added as",
        ));
    }
    let world = ctxt.world()?;
    let reflect_asset = initialized_asset(&world, asset_type_id)?;
    let handle = world.with_world_mut(|w| reflect_asset.add(w, owned.as_ref()))?;
    typed_handle_reference(ctxt, asset_type_id, handle)
}

/// A reference to the asset of the given type a handle points to, or `None` if there is no such asset (yet).
fn get(
    ctxt: FunctionCallContext,
    asset_type_id: TypeId,
    handle: &ReflectReference,
) -> Result<Option<ReflectReference>, InteropError> {
    let handle = ctxt.asset_handle(handle)?;
    if handle.type_id() != asset_type_id {
        return Err(InteropError::str("the handle is not of the asset type"));
    }
    let world = ctxt.world()?;
    let reflect_asset = reflect_asset(&world, asset_type_id)?;
    if !world.with_world(|w| reflect_asset.get(w, handle.id()).is_some())? {
        return Ok(None);
    }
    // SAFETY: the handle's asset type was checked above
    Ok(Some(unsafe {
        ReflectReference::asset_by_id(handle, asset_type_id, ctxt.schema()?)?
    }))
}

/// Functions on every asset type: `Image.load(path)`
pub enum AssetTypeFunctions {}

/// Functions on every asset type: `Image.load(path)`
#[script_bindings(
    remote,
    name = "asset_type_functions",
    bms_bindings_path = "bevy_mod_scripting_bindings",
    on_types(applies_to = ReflectAsset)
)]
impl AssetTypeFunctions {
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
        asset_type: TypeOf<TypeIndex, A>,
        path: String,
    ) -> Result<ValueOf<Handle<A>>, InteropError> {
        let asset_type_id = rust_type_id(ctxt.schema()?, *asset_type)?;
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
        asset_type: TypeOf<TypeIndex, A>,
        value: ValueOf<A>,
    ) -> Result<ValueOf<Handle<A>>, InteropError> {
        let asset_type_id = rust_type_id(ctxt.schema()?, *asset_type)?;
        add(ctxt, &value.into_inner(), asset_type_id).map(ValueOf::new)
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
        asset_type: TypeOf<TypeIndex, A>,
        handle: ValueOf<Handle<A>>,
    ) -> Result<Option<ValueOf<A>>, InteropError> {
        let asset_type_id = rust_type_id(ctxt.schema()?, *asset_type)?;
        Ok(get(ctxt, asset_type_id, &handle.into_inner())?.map(ValueOf::new))
    }

    /// Whether the asset a handle points to is loaded or added.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `asset_type`: The asset type, filled in automatically.
    /// * `handle`: The handle to the asset.
    /// Returns:
    /// * `has_asset`: Whether the asset exists.
    fn has_asset(
        ctxt: FunctionCallContext,
        asset_type: TypeOf<TypeIndex, A>,
        handle: ValueOf<Handle<A>>,
    ) -> Result<bool, InteropError> {
        let asset_type_id = rust_type_id(ctxt.schema()?, *asset_type)?;
        Ok(get(ctxt, asset_type_id, &handle.into_inner())?.is_some())
    }
}

/// Wraps an untyped handle in a reference to a `Handle<T>`, where `T` is the asset type with `asset_type_id`.
///
/// The handle type is found through the [`ReflectHandle`] type data of the registered handle types.
fn typed_handle_reference(
    ctxt: FunctionCallContext,
    asset_type_id: TypeId,
    handle: UntypedHandle,
) -> Result<ReflectReference, InteropError> {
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
                InteropError::str(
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
    in_namespace = "bms.world"
)]
impl World {
    /// Whether the asset and all of its dependencies are loaded.
    ///
    /// Arguments:
    /// * `ctxt`: The function call context.
    /// * `handle`: The handle to the asset.
    /// Returns:
    /// * `loaded`: Whether the asset and its dependencies are loaded.
    fn is_loaded(
        ctxt: FunctionCallContext,
        handle: ValueOf<Handle<A>>,
    ) -> Result<bool, InteropError> {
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
    ) -> Result<String, InteropError> {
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
}
