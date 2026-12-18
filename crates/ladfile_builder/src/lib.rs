//! Parsing definitions for the LAD (Language Agnostic Decleration) file format.
mod generics;
pub mod plugin;

use bevy_ecs::{
    reflect::{ReflectBundle, ReflectComponent, ReflectResource},
    world::World,
};
use bevy_log::warn;
use bevy_mod_scripting_bindings::{
    Callable, FunctionCallContext, FunctionScope, IntoSink, MarkAsCore, MarkAsGenerated,
    MarkAsSignificant, Reference, RegisteredFunction, ScriptNamespace, ScriptTypeDescriptor,
    ScriptValue, StaticTypeRef, TypeInfoExtensions,
    query::{
        ScriptBundleRegistration, ScriptComponentRegistration, ScriptResourceRegistration,
        ScriptTypeRegistration,
    },
};
pub use bevy_mod_scripting_bindings_domain::*; // re-export the thing we use
use bevy_platform::collections::{HashMap, HashSet};
use bevy_reflect::{
    NamedField, ReflectRef, TypeInfo, TypeRegistry, Typed, UnnamedField, enums::VariantInfo,
    std_traits::ReflectDefault,
};
use generics::{
    GenericTypeSpec, instantiate_path, is_param_marker, marker_param, name_function_generics,
    named_type_infos,
};
use ladfile::*;
use std::{
    any::TypeId,
    borrow::Cow,
    cmp::{max, min},
    ffi::OsString,
    path::PathBuf,
    sync::Arc,
};

/// The types scripts see as primitives, each with its kind.
fn primitive_type_ids() -> Vec<(TypeId, ReflectionPrimitiveKind)> {
    use ReflectionPrimitiveKind as P;
    vec![
        (TypeId::of::<bool>(), P::Bool),
        (TypeId::of::<isize>(), P::Isize),
        (TypeId::of::<i8>(), P::I8),
        (TypeId::of::<i16>(), P::I16),
        (TypeId::of::<i32>(), P::I32),
        (TypeId::of::<i64>(), P::I64),
        (TypeId::of::<i128>(), P::I128),
        (TypeId::of::<usize>(), P::Usize),
        (TypeId::of::<u8>(), P::U8),
        (TypeId::of::<u16>(), P::U16),
        (TypeId::of::<u32>(), P::U32),
        (TypeId::of::<u64>(), P::U64),
        (TypeId::of::<u128>(), P::U128),
        (TypeId::of::<f32>(), P::F32),
        (TypeId::of::<f64>(), P::F64),
        (TypeId::of::<char>(), P::Char),
        // `&'static str` first, so it is the type of `Str`
        (TypeId::of::<&'static str>(), P::Str),
        (TypeId::of::<str>(), P::Str),
        (TypeId::of::<String>(), P::String),
        (TypeId::of::<OsString>(), P::OsString),
        (TypeId::of::<PathBuf>(), P::PathBuf),
        (
            TypeId::of::<FunctionCallContext<'static>>(),
            P::FunctionCallContext,
        ),
        (TypeId::of::<Arc<dyn Callable>>(), P::DynamicFunction),
        (TypeId::of::<ScriptValue>(), P::ScriptValue),
        (TypeId::of::<Reference>(), P::ReflectReference),
        (TypeId::of::<StaticTypeRef>(), P::StaticTypeRef),
    ]
}

/// The primitive kind of the type, if scripts see it as a primitive.
pub(crate) fn primitive_kind_of(type_id: TypeId) -> Option<ReflectionPrimitiveKind> {
    primitive_type_ids()
        .into_iter()
        .find_map(|(id, kind)| (id == type_id).then_some(kind))
}

/// The type of a primitive kind, if it has one.
fn primitive_type_id(kind: &ReflectionPrimitiveKind) -> Option<TypeId> {
    primitive_type_ids()
        .into_iter()
        .find_map(|(id, k)| (&k == kind).then_some(id))
}

/// Whether the type is registered as an asset.
fn is_asset_type(registry: &TypeRegistry, type_id: TypeId) -> bool {
    registry
        .get_type_data::<bevy_asset::ReflectAsset>(type_id)
        .is_some()
}

/// A builder for constructing LAD files.
/// This should be your preferred way of constructing LAD files.
pub struct LadFileBuilder<'t> {
    file: LadFile,
    type_id_mapping: HashMap<TypeId, LadTypeId>,
    type_registry: &'t TypeRegistry,
    sorted: bool,
    exclude_types_involving_unregistered_types: bool,
    generic_types: Vec<GenericTypeSpec>,
}

impl<'t> LadFileBuilder<'t> {
    /// Create a new LAD file builder without default primitives.
    pub fn new_empty(type_registry: &'t TypeRegistry) -> Self {
        Self {
            file: LadFile::new(),
            type_id_mapping: HashMap::new(),
            type_registry,
            sorted: false,
            exclude_types_involving_unregistered_types: false,
            generic_types: Vec::new(),
        }
    }

    /// Create a new LAD file builder loaded with primitives.
    pub fn new(type_registry: &'t TypeRegistry) -> Self {
        use ReflectionPrimitiveKind::*;
        let mut builder = Self::new_empty(type_registry);

        builder
            .add_bms_primitive(Bool,"A boolean value")
            .add_bms_primitive(Isize, "A signed pointer-sized integer")
            .add_bms_primitive(I8, "A signed 8-bit integer")
            .add_bms_primitive(I16, "A signed 16-bit integer")
            .add_bms_primitive(I32, "A signed 32-bit integer")
            .add_bms_primitive(I64, "A signed 64-bit integer")
            .add_bms_primitive(I128, "A signed 128-bit integer")
            .add_bms_primitive(Usize, "An unsigned pointer-sized integer")
            .add_bms_primitive(U8, "An unsigned 8-bit integer")
            .add_bms_primitive(U16, "An unsigned 16-bit integer")
            .add_bms_primitive(U32, "An unsigned 32-bit integer")
            .add_bms_primitive(U64, "An unsigned 64-bit integer")
            .add_bms_primitive(U128, "An unsigned 128-bit integer")
            .add_bms_primitive(F32, "A 32-bit floating point number")
            .add_bms_primitive(F64, "A 64-bit floating point number")
            .add_bms_primitive(Char, "An 8-bit character")
            .add_bms_primitive(Str, "A string slice")
            .add_bms_primitive(String, "A heap allocated string")
            .add_bms_primitive(OsString, "A heap allocated OS string")
            .add_bms_primitive(PathBuf, "A heap allocated file path")
            .add_bms_primitive(FunctionCallContext, "Function call context, if accepted by a function, means the function can access the world in arbitrary ways.")
            .add_bms_primitive(DynamicFunction, "A callable dynamic function")
            .add_bms_primitive(DynamicFunctionMut, "A stateful and callable dynamic function")
            .add_bms_primitive(ScriptValue, "A value representing the union of all representable values")
            .add_bms_primitive(ReflectReference, "A reference to a reflectable type")
            .add_bms_primitive(StaticTypeRef, "A type itself, used to reach its static members, i.e. `Vec3` in `Vec3.new{}`. Functions on it are shared by all types");

        builder
    }

    /// Set whether types involving unregistered types should be excluded.
    /// I.e. `HashMap<T, V>` with T or V not being registered will be excluded.
    pub fn set_exclude_including_unregistered(&mut self, exclude: bool) -> &mut Self {
        self.exclude_types_involving_unregistered_types = exclude;
        self
    }

    /// Set whether the LAD file should be sorted at build time.
    pub fn set_sorted(&mut self, sorted: bool) -> &mut Self {
        self.sorted = sorted;
        self
    }

    /// Add a BMS primitive to the LAD file.
    /// Will do nothing if the type is not a BMS primitive.
    pub fn add_bms_primitive(
        &mut self,
        primitive: ReflectionPrimitiveKind,
        docs: impl Into<Cow<'static, str>>,
    ) -> &mut Self {
        let type_ident = primitive.to_string();
        let lad_type_id = LadTypeId::new_string_id(type_ident.clone().into());
        if let Some(type_id) = primitive_type_id(&primitive) {
            self.type_id_mapping.insert(type_id, lad_type_id.clone());
        }
        self.insert_type(
            lad_type_id,
            LadTypeDefinition {
                identifier: type_ident.clone(),
                crate_: None,
                namespace: String::new(),
                path: type_ident,
                generics: vec![],
                documentation: Some(docs.into().to_string()),
                associated_functions: vec![],
                layout: LadTypeLayout::Opaque,
                generated: false,
                insignificance: default_importance(),
                metadata: LadTypeMetadata {
                    is_component: false,
                    is_resource: false,
                    is_bundle: false,
                    is_asset: false,
                    is_reflect: false,
                    mapped_to_primitive_kind: Some(primitive),
                    registration: None,
                    default: None,
                    misc: Default::default(),
                },
            },
        );
        self
    }

    /// Adds a type to the file, replacing any with the same id.
    fn insert_type(&mut self, type_id: LadTypeId, lad_type: impl Into<LadType>) {
        self.file.types.insert(type_id, lad_type.into());
    }

    /// Mark a type as generated.
    pub fn mark_generated(&mut self, type_id: TypeId) -> &mut Self {
        let type_id = self.lad_id_from_type_id(type_id);
        if let Some(t) = self.file.get_reference_type_mut(&type_id) {
            t.generated = true;
        }
        self
    }

    /// Set the insignificance value of a type.
    pub fn set_insignificance(&mut self, type_id: TypeId, importance: usize) -> &mut Self {
        let type_id = self.lad_id_from_type_id(type_id);
        if let Some(t) = self.file.get_reference_type_mut(&type_id) {
            t.insignificance = importance;
        }
        self
    }

    /// Adds a value of the given type to a script namespace, see [`Self::add_namespace_value`].
    pub fn add_namespace_value_of<T: IntoSink>(
        &mut self,
        namespace: impl Into<Cow<'static, str>>,
        name: impl Into<Cow<'static, str>>,
    ) -> &mut Self {
        self.add_namespace_value(namespace, name, &T::script_type())
    }

    /// Adds a type which does not implement reflect to the list of types.
    pub fn add_nonreflect_type<T: 'static>(
        &mut self,
        crate_: Option<&str>,
        documentation: &str,
    ) -> &mut Self {
        let path = std::any::type_name::<T>().to_string();
        let identifier = path
            .split("::")
            .last()
            .map(|o| o.to_owned())
            .unwrap_or_else(|| path.clone());

        let lad_type_id = self.lad_id_from_type_id(std::any::TypeId::of::<T>());
        self.insert_type(
            lad_type_id,
            LadTypeDefinition {
                identifier,
                crate_: crate_.map(|s| s.to_owned()),
                // types which are not reflected cannot be imported by scripts
                namespace: String::new(),
                path,
                generics: vec![],
                documentation: Some(documentation.trim().to_owned()),
                associated_functions: vec![],
                layout: LadTypeLayout::Opaque,
                generated: false,
                insignificance: default_importance(),
                metadata: LadTypeMetadata {
                    is_component: false,
                    is_resource: false,
                    is_bundle: false,
                    is_asset: false,
                    is_reflect: false,
                    mapped_to_primitive_kind: primitive_kind_of(std::any::TypeId::of::<T>()),
                    registration: None,
                    default: None,
                    misc: Default::default(),
                },
            },
        );
        self
    }

    // TODO: disabled until `ScriptData` is ported and `ScriptTypeDescriptor` can describe data types
    // /// The id of a data type (see `#[derive(ScriptData)]`), adding it and the types it is made of to the file as a
    // /// [`LadType::Data`]. It isn't reflected, its parts are described by how they are passed.
    // fn add_script_data(&mut self, info: &'static ScriptDataInfo) -> LadTypeId {
    //     let type_id = (info.type_id)();
    //     let lad_type_id = LadTypeId::new_string_id(info.path.into());
    //     self.type_id_mapping.insert(type_id, lad_type_id.clone());
    //     if self.file.types.contains_key(&lad_type_id) {
    //         return lad_type_id;
    //     }
    //     let crate_ = info.path.split("::").next().map(str::to_owned);
    //     let mut data_type = LadDataType {
    //         identifier: info.identifier.to_owned(),
    //         namespace: info
    //             .namespace
    //             .map(str::to_owned)
    //             .or_else(|| crate_.clone())
    //             .unwrap_or_default(),
    //         crate_,
    //         path: info.path.to_owned(),
    //         documentation: info.docs.map(|docs| docs.trim().to_owned()),
    //         shape: LadDataShape::Fields(vec![]),
    //     };
    //     // added before its parts, which may refer to the type itself
    //     self.insert_type(lad_type_id.clone(), data_type.clone());
    //     data_type.shape = match &info.shape {
    //         ScriptDataShape::Fields(fields) => LadDataShape::Fields(
    //             fields
    //                 .iter()
    //                 .map(|field| LadNamedField {
    //                     name: field.name.to_owned(),
    //                     type_: self.lad_kind(&(field.type_info)(), true),
    //                     // fields with a default can be left out
    //                     has_default: (field.default)().is_some(),
    //                 })
    //                 .collect(),
    //         ),
    //         // one union, the variants which are unions themselves (i.e. names) included
    //         ScriptDataShape::Union(variants) => {
    //             let mut kinds = Vec::with_capacity(variants.len());
    //             for variant in variants.iter() {
    //                 match self.lad_kind(&variant(), true) {
    //                     LadTypeKind::Union(inner) => kinds.extend(inner),
    //                     kind => kinds.push(kind),
    //                 }
    //             }
    //             LadDataShape::Union(kinds)
    //         }
    //     };
    //     self.insert_type(lad_type_id.clone(), data_type);
    //     lad_type_id
    // }

    /// Adds a type which is only known by its path, i.e. the asset type of `Handle<Font>`, which isn't reflected.
    /// It goes in the namespace of the reflected types of its crate, if there are any, so `text.Font` sits next to `text.TextFont`.
    pub(crate) fn add_opaque_type(&mut self, type_id: TypeId, path: &str) -> LadTypeId {
        let lad_type_id = LadTypeId::new_string_id(path.to_owned().into());
        self.type_id_mapping.insert(type_id, lad_type_id.clone());
        if self.file.types.contains_key(&lad_type_id) {
            return lad_type_id;
        }
        let crate_ = path.split("::").next().map(str::to_owned);
        // generic arguments are named by the segment before them, i.e. `Foo` in `a::Foo<b::Bar>`
        let identifier = path
            .split('<')
            .next()
            .and_then(|p| p.rsplit("::").next())
            .unwrap_or(path)
            .to_owned();
        // only if they agree, i.e. not for `bevy_platform`, whose `Instant` is in `time`
        let crate_name = crate_.clone().unwrap_or_default();
        let namespaces: HashSet<String> = self
            .type_registry
            .iter()
            .filter(|registration| {
                registration.type_info().type_path_table().crate_name() == crate_.as_deref()
            })
            .map(|registration| {
                registration
                    .data::<ScriptNamespace>()
                    .map(|n| n.0.to_string())
                    .unwrap_or_else(|| crate_name.clone())
            })
            .collect();
        let namespace = match namespaces.len() {
            1 => namespaces.into_iter().next().unwrap_or(crate_name),
            _ => crate_name,
        };
        self.insert_type(
            lad_type_id.clone(),
            LadTypeDefinition {
                identifier,
                crate_,
                namespace,
                path: path.to_owned(),
                generics: vec![],
                documentation: Some(
                    "Not reflected: scripts can only pass values of it around.".to_owned(),
                ),
                associated_functions: vec![],
                layout: LadTypeLayout::Opaque,
                generated: false,
                insignificance: default_importance(),
                metadata: LadTypeMetadata {
                    is_component: false,
                    is_resource: false,
                    is_bundle: false,
                    is_asset: false,
                    is_reflect: false,
                    mapped_to_primitive_kind: None,
                    registration: None,
                    default: None,
                    misc: Default::default(),
                },
            },
        );
        lad_type_id
    }

    /// Add a type definition to the LAD file.
    ///
    /// Equivalent to calling [`Self::add_type_info`] with `T::type_info()`.
    pub fn add_type<T: Typed>(&mut self) -> &mut Self {
        self.add_type_info(T::type_info());
        self
    }

    /// Add a type definition to the LAD file.
    /// Will overwrite any existing type definitions with the same type id.
    pub fn add_type_info(&mut self, type_info: &TypeInfo) -> &mut Self {
        // markers are registered to describe generic types, they are not types of their own,
        // and types without an identifier, i.e. `()` in `Time<()>`, can't be named
        if is_param_marker(self.type_registry, type_info.type_id())
            || type_info.type_path_table().ident().is_none()
        {
            return self;
        }
        // instantiations of declared generic types are excluded here as types are in `build`, since they aren't types
        if self.exclude_types_involving_unregistered_types
            && self
                .matches_against_declared_generic_shape(type_info)
                .is_some()
            && self.has_unknowns(type_info.type_id())
        {
            return self;
        }
        let registration = self.type_registry.get(type_info.type_id());

        let mut insignificance = default_importance();
        let mut generated = false;
        let mut is_component = false;
        let mut is_resource = false;
        let mut is_bundle = false;
        let is_reflect = true;
        if let Some(registration) = registration {
            if registration.contains::<MarkAsGenerated>() {
                generated = true;
            }
            if registration.contains::<MarkAsCore>() {
                insignificance = default_importance() / 2;
            }
            if registration.contains::<MarkAsSignificant>() {
                insignificance = default_importance() / 4;
            }
            if registration.contains::<ReflectResource>() {
                is_resource = true
            }
            if registration.contains::<ReflectComponent>() {
                is_component = true
            }
            if registration.contains::<ReflectBundle>() {
                is_bundle = true
            }
        }
        let is_asset = is_asset_type(self.type_registry, type_info.type_id());

        let crate_ = type_info
            .type_path_table()
            .crate_name()
            .map(|s| s.to_owned());
        let namespace = registration
            .and_then(|r| r.data::<ScriptNamespace>())
            .map(|n| n.0.to_string())
            .or_else(|| crate_.clone())
            .unwrap_or_default();

        let metadata = LadTypeMetadata {
            is_component,
            is_resource,
            is_bundle,
            is_asset,
            is_reflect,
            mapped_to_primitive_kind: primitive_kind_of(type_info.type_id()),
            // resources are components too, so they are checked first
            registration: Some(self.lad_id_from_type_id(if is_resource {
                TypeId::of::<ScriptResourceRegistration>()
            } else if is_component {
                TypeId::of::<ScriptComponentRegistration>()
            } else if is_bundle {
                TypeId::of::<ScriptBundleRegistration>()
            } else {
                TypeId::of::<ScriptTypeRegistration>()
            })),
            default: self.lad_default(type_info.type_id()),
            misc: Default::default(),
        };
        let type_id = self.lad_id_from_type_id(type_info.type_id());
        let generic_type = self.add_generic_type_of(type_info);
        // instantiations of declared generic types aren't types of the file, they are recorded on the generic type
        if let Some(generic_type) = generic_type {
            self.record_instantiation(&generic_type, type_info, metadata);
            return self;
        }
        let lad_type = LadTypeDefinition {
            identifier: type_info
                .type_path_table()
                .ident()
                .unwrap_or_default()
                .to_string(),
            generics: type_info
                .generics()
                .iter()
                .map(|param| LadGeneric {
                    type_id: self.lad_id_from_type_id(param.type_id()),
                    name: param.name().to_string(),
                })
                .collect(),
            documentation: type_info.docs().map(|s| s.to_string()),
            associated_functions: Vec::new(),
            crate_,
            namespace,
            path: type_info.type_path_table().path().to_owned(),
            layout: self.lad_layout_from_type_info(type_info),
            generated,
            insignificance,
            metadata,
        };
        self.insert_type(type_id, lad_type);
        self
    }

    /// Adds all nested types within the given script type.
    pub fn add_script_type(&mut self, script_type: &ScriptTypeDescriptor) -> &mut Self {
        self.lad_kind(script_type, true);
        self
    }

    /// Adds a type and the types it's made of, i.e. `T` for `Vec<T>`.
    pub fn add_type_info_with_nested(&mut self, type_info: &'static TypeInfo) -> &mut Self {
        self.lad_type_info_kind(type_info, true);
        self
    }

    /// Add a function definition to the LAD file.
    /// Will overwrite any existing function definitions with the same function id.
    ///
    /// Parses argument and return specific docstrings as per: <https://github.com/rust-lang/rust/issues/57525>
    ///
    /// i.e. looks for blocks like:
    /// ```rust,ignore
    /// /// Arguments:
    /// ///  * `arg_name`: docstring1
    /// ///  * `arg_name2`: docstring2
    /// ///
    /// /// Returns:
    /// ///  * `return_name`: return docstring
    /// ```
    ///
    /// And then removes them from the original block, instead putting it in each argument / return docstring
    ///
    /// Functions which are members of a namespace are added with [`Self::add_namespace_function`], as their info doesn't say which namespace.
    pub fn add_function_info(&mut self, function: &RegisteredFunction) -> &mut Self {
        let namespace = match &function.scope {
            FunctionScope::Builtin => LadFunctionNamespace::Global,
            FunctionScope::Namespace(namespace) => {
                return self.add_namespace_function(namespace.clone(), function);
            }
            FunctionScope::OnType(type_id) => {
                LadFunctionNamespace::Type(self.lad_named_type_of(*type_id))
            }
        };
        let function_id = self.lad_function_id_from_info(function);
        self.insert_function(function_id, namespace, function, None)
    }

    /// Adds a function shared between all types (one on [`StaticTypeRef`]) as seen on the given type.
    ///
    /// If the function is generic over the type it is called on, i.e. `load(asset_type: TypeOf<StaticTypeRef, A>) -> Handle<A>`,
    /// the parameter is the given type: `Handle<Image>` on `Image`. Such a function is only added if every type its signature
    /// applies the parameter to is registered with the given type, i.e. not on `Vec3`, as `Handle<Vec3>` isn't a type.
    pub fn add_function_info_bound_to(
        &mut self,
        function: &RegisteredFunction,
        type_info: &'static TypeInfo,
    ) -> &mut Self {
        let signature = &function.signature;
        let instantiated = match signature.params.first().map(|param| &param.script_type) {
            Some(ScriptTypeDescriptor::TypeOf(of, _)) => Some((*of, type_info)),
            _ => None,
        };
        if let Some((marker, with)) = instantiated {
            let mut named = Vec::new();
            for script_type in signature
                .params
                .iter()
                .map(|param| &param.script_type)
                .chain([&signature.returns])
            {
                named_type_infos(script_type, &mut named);
            }
            let instantiable = named.iter().all(|named| {
                instantiate_path(named.type_path(), marker.type_path(), with.type_path())
                    .is_none_or(|path| self.type_registry.get_with_type_path(&path).is_some())
            });
            if !instantiable {
                return self;
            }
        }
        let function_id = LadFunctionId::new_string_id(format!(
            "{}::{}",
            self.lad_id_from_type_id(type_info.type_id()),
            function.name
        ));
        let namespace = LadFunctionNamespace::Type(self.lad_named_type_of(type_info.type_id()));
        // the type is the receiver, bound rather than passed
        let mut bound = function.clone();
        if !bound.signature.params.is_empty() {
            bound.signature.params.remove(0);
        }
        self.insert_function(function_id, namespace, &bound, instantiated)
    }

    /// The named type of a registered type, see [`Self::lad_named_type`], or its id if it isn't registered
    fn lad_named_type_of(&mut self, type_id: TypeId) -> LadNamedType {
        match self.type_registry.get_type_info(type_id) {
            Some(type_info) => self.lad_named_type(type_info, false),
            None => self.lad_id_from_type_id(type_id).into(),
        }
    }

    /// Adds a function which is a member of a script namespace, i.e. `import_namespace("bms").log_info`.
    pub fn add_namespace_function(
        &mut self,
        namespace: impl Into<Cow<'static, str>>,
        function: &RegisteredFunction,
    ) -> &mut Self {
        let namespace = namespace.into();
        let function_id = LadFunctionId::new_string_id(format!("{namespace}::{}", function.name));
        self.file
            .namespaces
            .entry(namespace.clone())
            .or_default()
            .functions
            .insert(function.name.clone(), function_id.clone());
        self.insert_function(
            function_id,
            LadFunctionNamespace::Namespace { namespace },
            function,
            None,
        )
    }

    /// Adds a value which is a member of a script namespace.
    pub fn add_namespace_value(
        &mut self,
        namespace: impl Into<Cow<'static, str>>,
        name: impl Into<Cow<'static, str>>,
        script_type: &ScriptTypeDescriptor,
    ) -> &mut Self {
        self.add_script_type(script_type);
        let type_kind = self.lad_type_kind(script_type);
        self.add_namespace_instance(namespace, name, type_kind)
    }

    /// Adds a value which is a member of a script namespace, with a type the builder can't describe itself, replacing any value with that name.
    pub fn add_namespace_instance(
        &mut self,
        namespace: impl Into<Cow<'static, str>>,
        name: impl Into<Cow<'static, str>>,
        type_kind: LadTypeKind,
    ) -> &mut Self {
        self.file
            .namespaces
            .entry(namespace.into())
            .or_default()
            .values
            .insert(
                name.into(),
                LadInstance {
                    type_kind,
                    is_static: false,
                },
            );
        self
    }

    /// Adds a function on a variant of an enum, i.e. a function on `EnumVariantRef` as seen on the variant.
    pub fn add_variant_function_info(
        &mut self,
        function: &RegisteredFunction,
        enum_type: TypeId,
        variant: &str,
    ) -> &mut Self {
        let function_id = LadFunctionId::new_string_id(format!(
            "{}::{variant}::{}",
            self.lad_id_from_type_id(enum_type),
            function.name
        ));
        let namespace = LadFunctionNamespace::Variant {
            type_id: self.lad_named_type_of(enum_type),
            variant: variant.to_owned().into(),
        };
        self.insert_function(function_id, namespace, function, None)
    }

    /// `instantiated` fixes a parameter of a generic function, given by its marker, to a type, see [`Self::add_function_info_bound_to`].
    fn insert_function(
        &mut self,
        function_id: LadFunctionId,
        namespace: LadFunctionNamespace,
        function: &RegisteredFunction,
        instantiated: Option<(&'static TypeInfo, &'static TypeInfo)>,
    ) -> &mut Self {
        let default_docstring = Cow::Owned("".into());
        let (main_docstring, arg_docstrings, return_docstring) =
            Self::split_docstring(function.docs.as_ref().unwrap_or(&default_docstring));

        let mut identifier = function.name.as_ref();
        let mut overload_index = None;
        if identifier.contains("-") {
            let mut parts = identifier.split("-");
            if let Some(less_overload) = parts.next() {
                identifier = less_overload;
            }
            if let Some(number) = parts.next() {
                overload_index = number.parse::<usize>().ok()
            }
        }

        // the signature leaves out what BMS injects, i.e. the call context: scripts never pass it
        let signature = &function.signature;
        let mut arguments: Vec<_> = signature
            .params
            .iter()
            .enumerate()
            .map(|(idx, arg)| {
                let kind = self.lad_type_kind(&arg.script_type);
                LadArgument {
                    kind,
                    documentation: arg_docstrings.iter().find_map(|(name, doc)| {
                        (Some(name.as_str()) == arg.name.as_deref())
                            .then_some(Cow::Owned(doc.clone()))
                    }),
                    name: Some(
                        arg.name
                            .clone()
                            .unwrap_or_else(|| Cow::Owned(format!("arg{}", idx + 1))),
                    ),
                }
            })
            .collect();
        // from the signature rather than the documented kinds, which spell instantiations of generic types by their generic type
        let first_arg = signature.params.first().map(|arg| &arg.script_type);
        let receiver = match &namespace {
            LadFunctionNamespace::Type(_) => match (&function.scope, first_arg) {
                (
                    FunctionScope::OnType(type_id),
                    Some(
                        ScriptTypeDescriptor::Ref(arg)
                        | ScriptTypeDescriptor::Mut(arg)
                        | ScriptTypeDescriptor::Val(arg),
                    ),
                ) => arg.type_id() == *type_id,
                _ => false,
            },
            // functions on variants are called on the variant, i.e. `MyEnum.Variant:new{}`
            LadFunctionNamespace::Variant { .. } => !arguments.is_empty(),
            LadFunctionNamespace::Global | LadFunctionNamespace::Namespace { .. } => false,
        };

        let mut return_type = LadArgument {
            name: return_docstring.as_ref().cloned().map(|(n, _)| n.into()),
            documentation: return_docstring.map(|(_, v)| v.into()),
            kind: self.lad_type_kind(&signature.returns),
        };
        // parameters fixed by binding the function to a type, i.e. `Handle<A>` is `Handle<Image>` on `Image`
        if let Some((marker, with)) = instantiated {
            let with = LadTypeKind::Val(self.lad_named_type(with, true));
            for kind in arguments
                .iter_mut()
                .chain([&mut return_type])
                .map(|arg| &mut arg.kind)
            {
                kind.replace_param(marker.type_path(), &with);
            }
        }
        let generics = name_function_generics(
            arguments
                .iter_mut()
                .chain([&mut return_type])
                .map(|arg| &mut arg.kind),
        );

        let lad_function = LadFunction {
            identifier: identifier.to_owned().into(),
            overload_index,
            arguments,
            receiver,
            return_type,
            generics,
            documentation: (!main_docstring.is_empty()).then_some(main_docstring.into()),
            namespace,
            metadata: LadFunctionMetadata {
                operator: ScriptOperatorNames::parse(identifier),
                misc: Default::default(),
            },
        };
        self.file.functions.insert(function_id, lad_function);
        self
    }

    /// Set the markdown description of the LAD file.
    pub fn set_description(&mut self, description: impl Into<String>) -> &mut Self {
        self.file.description = Some(description.into());
        self
    }

    fn has_unknowns(&self, type_id: TypeId) -> bool {
        if primitive_kind_of(type_id).is_some() {
            return false;
        }

        let type_info = match self.type_registry.get_type_info(type_id) {
            Some(info) => info,
            None => return true,
        };
        let inner_type_ids: Vec<_> = match type_info {
            TypeInfo::Struct(struct_info) => {
                struct_info.generics().iter().map(|g| g.type_id()).collect()
            }
            TypeInfo::TupleStruct(tuple_struct_info) => tuple_struct_info
                .generics()
                .iter()
                .map(|g| g.type_id())
                .collect(),
            TypeInfo::Tuple(tuple_info) => {
                tuple_info.generics().iter().map(|g| g.type_id()).collect()
            }
            TypeInfo::List(list_info) => vec![list_info.item_ty().id()],
            TypeInfo::Array(array_info) => vec![array_info.item_ty().id()],
            TypeInfo::Map(map_info) => vec![map_info.key_ty().id(), map_info.value_ty().id()],
            TypeInfo::Set(set_info) => vec![set_info.value_ty().id()],
            TypeInfo::Enum(enum_info) => enum_info.generics().iter().map(|g| g.type_id()).collect(),
            TypeInfo::Opaque(_) => vec![],
        };

        inner_type_ids.iter().any(|id| self.has_unknowns(*id))
    }

    /// Whether the type is a container, i.e. a list, map, set, array, `Option` or `Result`.
    fn is_container(&self, lad_type_id: &LadTypeId) -> bool {
        let Some(type_info) = self
            .type_id_mapping
            .iter()
            .find(|(_, id)| *id == lad_type_id)
            .and_then(|(type_id, _)| self.type_registry.get_type_info(*type_id))
        else {
            return false;
        };
        match type_info {
            TypeInfo::List(_) | TypeInfo::Array(_) | TypeInfo::Map(_) | TypeInfo::Set(_) => true,
            type_info => ["core::option::Option<", "core::result::Result<"]
                .iter()
                .any(|container| type_info.type_path().starts_with(container)),
        }
    }

    /// Build the finalized and optimized LAD file.
    pub fn build(&mut self) -> LadFile {
        let mut file = std::mem::replace(&mut self.file, LadFile::new());

        if self.exclude_types_involving_unregistered_types {
            let mut to_remove = HashSet::new();
            for reg in self.type_registry.iter() {
                let type_id = reg.type_id();
                if self.has_unknowns(type_id) {
                    to_remove.insert(self.lad_id_from_type_id(type_id));
                }
            }

            // remove those type ids
            file.types.retain(|id, _| !to_remove.contains(id));
        }

        self.add_named_generic_types(&mut file);

        // registration types left out of the file can't be referred to
        let type_ids: HashSet<_> = file.types.keys().cloned().collect();
        let instantiations = file
            .generic_types
            .values_mut()
            .flat_map(|generic| generic.instantiations.iter_mut().map(|i| &mut i.metadata));
        for metadata in file
            .types
            .values_mut()
            .filter_map(LadType::as_reference_mut)
            .map(|t| &mut t.metadata)
            .chain(instantiations)
        {
            if metadata
                .registration
                .as_ref()
                .is_some_and(|registration| !type_ids.contains(registration))
            {
                metadata.registration = None;
            }
        }

        // associate functions on type namespaces with their types
        for (function_id, function) in file.functions.iter() {
            match &function.namespace {
                LadFunctionNamespace::Type(LadNamedType::Id(type_id)) => {
                    if let Some(t) = file
                        .types
                        .get_mut(type_id)
                        .and_then(LadType::as_reference_mut)
                    {
                        t.associated_functions.push(function_id.clone());
                    } else if self.is_container(type_id) {
                        // i.e. `Option<Vec3>::new`, containers are described by what they contain rather than as types
                        bevy_log::debug!(
                            "Function {function_id} is on container type {type_id}, which is not a type of the LAD file."
                        );
                    } else {
                        warn!(
                            "Function {} is on type {}, but the type is not registered in the LAD file.",
                            function_id, type_id
                        );
                    }
                }
                LadFunctionNamespace::Type(LadNamedType::Generic { generic_type, args }) => {
                    match file
                        .generic_types
                        .get_mut(generic_type)
                        .and_then(|g| g.instantiations.iter_mut().find(|i| &i.args == args))
                    {
                        Some(instantiation) => {
                            instantiation.associated_functions.push(function_id.clone())
                        }
                        None => warn!(
                            "Function {function_id} is on an instantiation of {generic_type}, but the instantiation is not in the LAD file."
                        ),
                    }
                }
                // i.e. the constructors registered on every type, the markers included
                LadFunctionNamespace::Type(LadNamedType::Param { .. }) => bevy_log::debug!(
                    "Function {function_id} is on a generic parameter, which has no functions of its own."
                ),
                // variants are not types, backends find their functions by namespace
                LadFunctionNamespace::Global
                | LadFunctionNamespace::Variant { .. }
                | LadFunctionNamespace::Namespace { .. } => {}
            }
        }

        // the types scripts import from each namespace, by the name `import_namespace` gives them
        let mut types_by_id: Vec<_> = file.reference_types().collect();
        types_by_id.sort_by_key(|(id, _)| *id);
        let mut namespace_types = Vec::new();
        for (type_id, lad_type) in types_by_id {
            // primitives are values, and types which aren't reflected aren't in the type registry, so neither can be imported
            if lad_type.metadata.mapped_to_primitive_kind.is_some() || !lad_type.metadata.is_reflect
            {
                continue;
            }
            namespace_types.push((
                Cow::<'static, str>::Owned(lad_type.namespace.clone()),
                Cow::<'static, str>::Owned(lad_type.identifier.clone()),
                type_id.clone(),
            ));
        }
        for (namespace, name, type_id) in namespace_types {
            let types = &mut file.namespaces.entry(namespace).or_default().types;
            match types.get(&name) {
                // as at runtime, the first type with a name wins
                Some(existing) => warn!(
                    "{type_id} is not reachable from its namespace, {existing} has the same name"
                ),
                None => {
                    types.insert(name, type_id);
                }
            }
        }

        if self.sorted {
            // data types have no functions, and are neither generated nor more or less important than others
            let insignificance = |t: &LadType| {
                t.as_reference()
                    .map_or(default_importance(), |t| t.insignificance)
            };
            let has_functions = |t: &LadType| {
                t.as_reference()
                    .is_some_and(|t| !t.associated_functions.is_empty())
            };
            let generated = |t: &LadType| t.as_reference().is_some_and(|t| t.generated);
            file.types.sort_by(|ak, av, bk, bv| {
                let complexity_a: usize = av
                    .path()
                    .char_indices()
                    .filter_map(|(_, c)| (c == '<' || c == ',').then_some(1))
                    .sum();
                let complexity_b = bv
                    .path()
                    .char_indices()
                    .filter_map(|(_, c)| (c == '<' || c == ',').then_some(1))
                    .sum();

                let has_functions_a = has_functions(av);
                let has_functions_b = has_functions(bv);

                let ordered_by_name = ak.cmp(bk);
                let ordered_by_generics_complexity = complexity_a.cmp(&complexity_b);
                let ordered_by_generated = generated(av).cmp(&generated(bv));
                let ordered_by_having_functions = has_functions_b.cmp(&has_functions_a);
                let ordered_by_significance = insignificance(av).cmp(&insignificance(bv));

                ordered_by_significance
                    .then(ordered_by_having_functions)
                    .then(ordered_by_generics_complexity)
                    .then(ordered_by_name)
                    .then(ordered_by_generated)
            });

            file.functions.sort_keys();
            file.generic_types.sort_keys();
            file.namespaces.sort_keys();
            for namespace in file.namespaces.values_mut() {
                namespace.types.sort_keys();
                namespace.functions.sort_keys();
                namespace.values.sort_keys();
            }
        }

        file
    }

    /// Checks if a line is one of:
    /// - `# key:`
    /// - `key:`
    /// - `key`
    /// - `## key`
    ///
    /// Or similar patterns
    fn is_docstring_delimeter(key: &str, line: &str) -> bool {
        line.trim()
            .trim_start_matches("#")
            .trim_end_matches(":")
            .trim()
            .eq_ignore_ascii_case(key)
    }

    /// Parses lines of the pattern:
    /// * `arg` : val
    ///
    /// returning (arg,val) without markup
    fn parse_arg_docstring(line: &str) -> Option<(&str, &str)> {
        static ARG_DOCSTRING: std::sync::LazyLock<Option<regex::Regex>> =
            std::sync::LazyLock::new(|| {
                regex::Regex::new(r#"\s*\*\s*`(?<arg>[^`]+)`\s*[:-]\s*(?<val>.+[^\s]).*$"#).ok()
            });
        let captures = ARG_DOCSTRING.as_ref()?.captures(line)?;
        let arg = captures.name("arg")?;
        let val = captures.name("val")?;

        Some((arg.as_str(), val.as_str()))
    }

    /// Splits the docstring, into the following:
    /// - The main docstring
    /// - The argument docstrings
    /// - The return docstring
    ///
    /// While removing any prefixes
    fn split_docstring(
        docstring: &str,
    ) -> (String, Vec<(String, String)>, Option<(String, String)>) {
        // find a line containing only `Arguments:` ignoring spaces and markdown headings
        let lines = docstring.lines().collect::<Vec<_>>();

        // this must exist for us to parse any of the areas
        let argument_line_idx = match lines
            .iter()
            .enumerate()
            .find_map(|(idx, l)| Self::is_docstring_delimeter("arguments", l).then_some(idx))
        {
            Some(a) => a,
            None => return (docstring.to_owned(), vec![], None),
        };

        // this can, not exist, if arguments area does
        let return_line_idx = lines.iter().enumerate().find_map(|(idx, l)| {
            (Self::is_docstring_delimeter("returns", l)
                || Self::is_docstring_delimeter("return", l))
            .then_some(idx)
        });

        let return_area_idx = return_line_idx.unwrap_or(usize::MAX);
        let return_area_first = argument_line_idx > return_area_idx;
        let argument_range = match return_area_first {
            true => argument_line_idx..lines.len(),
            false => argument_line_idx..return_area_idx,
        };
        let return_range = match return_area_first {
            true => return_area_idx..argument_line_idx,
            false => return_area_idx..lines.len(),
        };
        let non_main_area =
            min(return_area_idx, argument_line_idx)..max(return_area_idx, argument_line_idx);

        let parsed_lines = lines
            .iter()
            .enumerate()
            .map(|(i, l)| {
                match Self::parse_arg_docstring(l) {
                    Some(parsed) => {
                        // figure out if it's in the argument, return or neither of the areas
                        // if return area doesn't exist assign everything to arguments
                        let in_argument_range = argument_range.contains(&i);
                        let in_return_range = return_range.contains(&i);
                        (l, Some((in_argument_range, in_return_range, parsed)))
                    }
                    None => (l, None),
                }
            })
            .collect::<Vec<_>>();

        // collect all argument docstrings, and the first return docstring, removing those lines from the docstring (and the argument/return headers)
        // any other ones leave alone
        let main_docstring = parsed_lines
            .iter()
            .enumerate()
            .filter_map(|(i, (l, parsed))| {
                ((!non_main_area.contains(&i) || !l.trim().is_empty())
                    && (i != return_area_idx && i != argument_line_idx)
                    && (parsed.is_none() || parsed.is_some_and(|(a, b, _)| !a && !b)))
                .then_some((**l).to_owned())
            })
            .collect::<Vec<_>>();

        let arg_docstrings = parsed_lines
            .iter()
            .filter_map(|(_l, parsed)| {
                parsed.and_then(|(is_arg, is_return, (a, b))| {
                    (is_arg && !is_return).then_some((a.to_owned(), b.to_owned()))
                })
            })
            .collect();

        let return_docstring = parsed_lines.iter().find_map(|(_l, parsed)| {
            parsed.and_then(|(is_arg, is_return, (a, b))| {
                (!is_arg && is_return).then_some((a.to_owned(), b.to_owned()))
            })
        });

        (main_docstring.join("\n"), arg_docstrings, return_docstring)
    }

    fn variant_identifier_for_non_enum(type_info: &TypeInfo) -> Cow<'static, str> {
        type_info
            .type_path_table()
            .ident()
            .unwrap_or_else(|| type_info.type_path_table().path())
            .into()
    }

    fn struct_variant_from_named_fields<'a, I: Iterator<Item = &'a NamedField>>(
        &mut self,
        name: Cow<'static, str>,
        fields: I,
    ) -> LadVariant {
        LadVariant::Struct {
            name,
            fields: fields
                .map(|field| LadNamedField {
                    name: field.name().to_string(),
                    type_: self.lad_field_kind(field.type_id(), field.type_info()),
                    has_default: self.has_default(field.type_id()),
                })
                .collect(),
        }
    }

    fn tuple_struct_variant_from_fields<'a, I: Iterator<Item = &'a UnnamedField>>(
        &mut self,
        name: Cow<'static, str>,
        fields: I,
    ) -> LadVariant {
        LadVariant::TupleStruct {
            name,
            fields: fields
                .map(|field| LadField {
                    type_: self.lad_field_kind(field.type_id(), field.type_info()),
                    has_default: self.has_default(field.type_id()),
                })
                .collect(),
        }
    }

    /// Whether the type has a registered `Default`, which is what constructors use to fill in missing fields
    fn has_default(&self, type_id: TypeId) -> bool {
        self.type_registry
            .get_type_data::<ReflectDefault>(type_id)
            .is_some()
    }

    fn lad_default(&self, type_id: TypeId) -> Option<LadDefault> {
        let default = self
            .type_registry
            .get_type_data::<ReflectDefault>(type_id)?
            .default();
        let variant = match default.reflect_ref() {
            ReflectRef::Enum(value) => Some(Cow::Owned(value.variant_name().to_owned())),
            _ => None,
        };
        Some(LadDefault { variant })
    }

    fn lad_layout_from_type_info(&mut self, type_info: &TypeInfo) -> LadTypeLayout {
        match type_info {
            TypeInfo::Struct(struct_info) => {
                let fields = (0..struct_info.field_len()).filter_map(|i| struct_info.field_at(i));

                LadTypeLayout::MonoVariant(self.struct_variant_from_named_fields(
                    Self::variant_identifier_for_non_enum(type_info),
                    fields,
                ))
            }
            TypeInfo::TupleStruct(tuple_struct_info) => {
                let fields = (0..tuple_struct_info.field_len())
                    .filter_map(|i| tuple_struct_info.field_at(i));

                LadTypeLayout::MonoVariant(self.tuple_struct_variant_from_fields(
                    Self::variant_identifier_for_non_enum(type_info),
                    fields,
                ))
            }
            TypeInfo::Enum(enum_info) => {
                let mut variants = Vec::new();
                for i in 0..enum_info.variant_len() {
                    if let Some(variant) = enum_info.variant_at(i) {
                        let variant_name = variant.name();
                        let variant = match variant {
                            VariantInfo::Struct(struct_variant_info) => {
                                let fields = (0..struct_variant_info.field_len())
                                    .filter_map(|i| struct_variant_info.field_at(i));

                                self.struct_variant_from_named_fields(variant_name.into(), fields)
                            }
                            VariantInfo::Tuple(tuple_variant_info) => {
                                let fields = (0..tuple_variant_info.field_len())
                                    .filter_map(|i| tuple_variant_info.field_at(i));

                                self.tuple_struct_variant_from_fields(variant_name.into(), fields)
                            }
                            VariantInfo::Unit(_) => LadVariant::Unit {
                                name: variant_name.into(),
                            },
                        };
                        variants.push(variant);
                    }
                }
                LadTypeLayout::Enum(variants)
            }
            _ => LadTypeLayout::Opaque,
        }
    }

    /// The kind of a field, or argument of a generic type, from its type information. Registering a type registers the
    /// types of its fields, but not when the type is instantiated with a marker, i.e. `Vec<A>` in `Time<A>`, so the
    /// registry isn't asked. Should only be used on those, as they are never going to contain untyped structures.
    fn lad_field_kind(
        &mut self,
        type_id: TypeId,
        type_info: Option<&'static TypeInfo>,
    ) -> LadTypeKind {
        match type_info {
            Some(type_info) => self.lad_type_info_kind(type_info, false),
            None => LadTypeKind::Unknown(self.lad_id_from_type_id(type_id)),
        }
    }

    /// Figures out whether the type is a primitive or not and creates the right type id
    fn lad_id_from_type_id(&mut self, type_id: TypeId) -> LadTypeId {
        // a special exception
        if type_id == std::any::TypeId::of::<World>() {
            return LadTypeId::new_string_id("World".into());
        }

        if let Some(lad_id) = self.type_id_mapping.get(&type_id) {
            return lad_id.clone();
        }

        let new_id = match primitive_kind_of(type_id) {
            Some(primitive) => LadTypeId::new_string_id(primitive.to_string().into()),
            None => {
                if let Some(info) = self.type_registry.get_type_info(type_id) {
                    LadTypeId::new_string_id(info.type_path_table().path().into())
                } else {
                    LadTypeId::new_string_id(format!("{type_id:?}").into())
                }
            }
        };

        self.type_id_mapping.insert(type_id, new_id.clone());
        new_id
    }

    fn lad_function_id_from_info(&mut self, function: &RegisteredFunction) -> LadFunctionId {
        let namespace_string = match &function.scope {
            FunctionScope::Builtin => "".to_string(),
            FunctionScope::Namespace(namespace) => namespace.to_string(),
            FunctionScope::OnType(type_id) => self.lad_id_from_type_id(*type_id).to_string(),
        };

        LadFunctionId::new_string_id(format!("{}::{}", namespace_string, function.name))
    }

    fn lad_type_kind(&mut self, script_type: &ScriptTypeDescriptor) -> LadTypeKind {
        self.lad_kind(script_type, false)
    }

    /// The kind of a value of a reflected type, from its type information: containers are described by what they
    /// hold, i.e. `Vec<T>` as a list of `T`. Also adds the types to the file if `register` is set.
    fn lad_type_info_kind(&mut self, type_info: &'static TypeInfo, register: bool) -> LadTypeKind {
        match self.lad_container_kind(type_info, register) {
            Some(kind) => kind,
            None => self.lad_kind(&ScriptTypeDescriptor::Val(type_info), register),
        }
    }

    /// The kind of a container or primitive, see [`Self::lad_type_info_kind`], `None` for any other type.
    fn lad_container_kind(
        &mut self,
        type_info: &'static TypeInfo,
        register: bool,
    ) -> Option<LadTypeKind> {
        let mut nested =
            |inner: &'static TypeInfo| Box::new(self.lad_type_info_kind(inner, register));
        let option_or_ok_type = |variant: &str| {
            type_info
                .as_enum()
                .ok()?
                .variant(variant)?
                .as_tuple_variant()
                .ok()?
                .field_at(0)?
                .type_info()
        };
        if let Ok(array) = type_info.as_array() {
            Some(LadTypeKind::Array(
                nested(array.item_info()?),
                array.capacity(),
            ))
        } else if let Ok(map) = type_info.as_map() {
            let key = nested(map.key_info()?);
            Some(LadTypeKind::HashMap(key, nested(map.value_info()?)))
        } else if let Ok(set) = type_info.as_set() {
            // sets only expose the type id of their values
            let inner = self.type_registry.get_type_info(set.value_ty().id())?;
            Some(LadTypeKind::HashSet(Box::new(
                self.lad_type_info_kind(inner, register),
            )))
        } else if let Ok(list) = type_info.as_list() {
            Some(LadTypeKind::Vec(nested(list.item_info()?)))
        } else if type_info.is_option() {
            Some(LadTypeKind::Option(nested(option_or_ok_type("Some")?)))
        } else if type_info.is_result() {
            Some(LadTypeKind::InteropResult(nested(option_or_ok_type("Ok")?)))
        } else if let Ok(tuple) = type_info.as_tuple() {
            let mut kinds = Vec::with_capacity(tuple.field_len());
            for index in 0..tuple.field_len() {
                kinds.push(*nested(tuple.field_at(index)?.type_info()?));
            }
            Some(LadTypeKind::Tuple(kinds))
        } else {
            primitive_kind_of(type_info.type_id()).map(LadTypeKind::Primitive)
        }
    }

    /// The named type of a value or reference: an instantiation of a declared generic type is the generic type applied
    /// to its arguments, i.e. `Handle<Image>`, in the layout of a generic type a marker is the parameter it stands for,
    /// any other type is its id. Also adds the types to the file if `register` is set.
    fn lad_named_type(&mut self, type_info: &'static TypeInfo, register: bool) -> LadNamedType {
        if is_param_marker(self.type_registry, type_info.type_id()) {
            return marker_param(type_info.type_path());
        }
        if register {
            self.add_type_info(type_info);
        }
        let Some(generic_type) = self.matches_against_declared_generic_type(type_info) else {
            return self.lad_id_from_type_id(type_info.type_id()).into();
        };
        let args = type_info
            .generics()
            .iter()
            .map(|arg| self.lad_generic_arg_kind(arg, register))
            .collect();
        LadNamedType::Generic { generic_type, args }
    }

    /// Converts a description of a type to its LAD kind, also adding the types it involves to the file if `register` is set.
    fn lad_kind(&mut self, script_type: &ScriptTypeDescriptor, register: bool) -> LadTypeKind {
        let nested = |builder: &mut Self, inner: &ScriptTypeDescriptor| {
            Box::new(builder.lad_kind(inner, register))
        };
        match script_type {
            ScriptTypeDescriptor::Unit => LadTypeKind::Tuple(Vec::new()),
            // in the layout of a generic type, the markers are its parameters, see `lad_named_type`
            ScriptTypeDescriptor::Ref(type_info) => {
                LadTypeKind::Ref(self.lad_named_type(type_info, register))
            }
            ScriptTypeDescriptor::Mut(type_info) => {
                LadTypeKind::Mut(self.lad_named_type(type_info, register))
            }
            ScriptTypeDescriptor::Val(type_info) => {
                LadTypeKind::Val(self.lad_named_type(type_info, register))
            }
            ScriptTypeDescriptor::Primitive(type_info) => {
                match primitive_kind_of(type_info.type_id()) {
                    Some(primitive) => LadTypeKind::Primitive(primitive),
                    None => {
                        if register {
                            self.add_type_info(type_info);
                        }
                        LadTypeKind::Unknown(self.lad_id_from_type_id(type_info.type_id()))
                    }
                }
            }
            ScriptTypeDescriptor::Reference => {
                LadTypeKind::Primitive(ReflectionPrimitiveKind::ReflectReference)
            }
            ScriptTypeDescriptor::Any => {
                LadTypeKind::Primitive(ReflectionPrimitiveKind::ScriptValue)
            }
            ScriptTypeDescriptor::Function => {
                LadTypeKind::Primitive(ReflectionPrimitiveKind::DynamicFunction)
            }
            ScriptTypeDescriptor::Option(inner) => LadTypeKind::Option(nested(self, inner)),
            ScriptTypeDescriptor::List(inner) => LadTypeKind::Vec(nested(self, inner)),
            ScriptTypeDescriptor::Map(key, value) => {
                LadTypeKind::HashMap(nested(self, key), nested(self, value))
            }
            ScriptTypeDescriptor::Fallible(inner) => {
                LadTypeKind::InteropResult(nested(self, inner))
            }
            ScriptTypeDescriptor::Rest(inner) => match inner.as_ref() {
                ScriptTypeDescriptor::Any => LadTypeKind::UntypedTuple,
                inner => LadTypeKind::TupleWithRest {
                    head: Vec::new(),
                    rest: nested(self, inner),
                },
            },
            ScriptTypeDescriptor::Tuple(inner) => {
                LadTypeKind::Tuple(inner.iter().map(|i| *nested(self, i)).collect())
            }
            ScriptTypeDescriptor::Union(inner) => {
                LadTypeKind::Union(inner.iter().map(|i| *nested(self, i)).collect())
            }
            ScriptTypeDescriptor::TypeOf(of, erased) => LadTypeKind::Type {
                of: self.lad_named_type(of, register),
                erased: nested(self, erased),
            },
            // TODO: the kinds only `TypedThrough` described, until `ScriptTypeDescriptor` has them
            // ThroughTypeInfo::Fields { type_info, variant } => LadTypeKind::Fields {
            //     of: self.lad_named_type(type_info, register),
            //     variant: variant.map(Cow::Borrowed),
            // },
            // ThroughTypeInfo::Function { params, returns } => LadTypeKind::Function {
            //     params: params.iter().map(|p| *nested(self, p)).collect(),
            //     returns: nested(self, returns),
            // },
            // ThroughTypeInfo::Literal(value) => LadTypeKind::Literal(Cow::Owned(value.clone())),
            // // always added, as unlike reflected types it isn't in the type registry the types of the file usually
            // // come from. A struct is passed as a map of its fields, like the payload of a constructor, an enum as a
            // // value of the union it names
            // ThroughTypeInfo::Data(info) => {
            //     let of = LadNamedType::Id(self.add_script_data(info));
            //     match info.shape {
            //         ScriptDataShape::Fields(_) => LadTypeKind::Fields { of, variant: None },
            //         ScriptDataShape::Union(_) => LadTypeKind::Val(of),
            //     }
            // }
            // // functions are bound before they are added, any placeholders left are documented as what they are at runtime
            // ThroughTypeInfo::Bound(BoundPlaceholder::Value) => {
            //     LadTypeKind::Primitive(ReflectionPrimitiveKind::ReflectReference)
            // }
            // ThroughTypeInfo::Bound(BoundPlaceholder::Fields) => self.lad_kind(
            //     &HashMap::<String, ScriptValue>::through_type_info(),
            //     register,
            // ),
        }
    }
}

#[cfg(test)]
mod test {
    use bevy_mod_scripting_bindings::{R, Rest, V, function::generics::A};
    use std::collections::HashMap;

    use bevy_reflect::Reflect;

    use super::*;
    use crate::generics::field_kinds;

    /// normalize line endings etc..
    fn normalize_file(file: &mut String) {
        *file = file.replace("\r\n", "\n");
    }

    #[test]
    fn test_empty_lad_file_serializes_correctly() {
        let lad_file = LadFile::new();
        let serialized = serialize_lad_file(&lad_file, false).unwrap();
        let deserialized = parse_lad_file(&serialized).unwrap();
        assert_eq!(lad_file, deserialized);
        assert_eq!(deserialized.version, ladfile::LAD_VERSION);
    }

    #[test]
    fn parse_docstrings_is_resistant_to_whitespace() {
        pretty_assertions::assert_eq!(
            LadFileBuilder::parse_arg_docstring("* `arg` : doc"),
            Some(("arg", "doc"))
        );
        pretty_assertions::assert_eq!(
            LadFileBuilder::parse_arg_docstring("  * `arg` - doc"),
            Some(("arg", "doc"))
        );
        pretty_assertions::assert_eq!(
            LadFileBuilder::parse_arg_docstring("   *   `arg`   :    doc     "),
            Some(("arg", "doc"))
        );
    }

    #[test]
    fn docstring_delimeter_detection_is_flexible() {
        assert!(LadFileBuilder::is_docstring_delimeter(
            "arguments",
            "arguments"
        ));
        assert!(LadFileBuilder::is_docstring_delimeter(
            "arguments",
            "Arguments:"
        ));
        assert!(LadFileBuilder::is_docstring_delimeter(
            "arguments",
            "## Arguments"
        ));
        assert!(LadFileBuilder::is_docstring_delimeter(
            "arguments",
            "## Arguments:"
        ));
        assert!(LadFileBuilder::is_docstring_delimeter(
            "arguments",
            "Arguments"
        ));
    }

    /// Helper function to assert that splitting the docstring produces the expected output.
    fn assert_docstring_split(
        input: &str,
        expected_main: &str,
        expected_args: &[(&str, &str)],
        expected_return: Option<(&str, &str)>,
        test_name: &str,
    ) {
        let (main, args, ret) = LadFileBuilder::split_docstring(input);

        pretty_assertions::assert_eq!(
            main,
            expected_main,
            "main docstring was incorrect - {}",
            test_name
        );

        let expected_args: Vec<(String, String)> = expected_args
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        pretty_assertions::assert_eq!(
            args,
            expected_args,
            "argument docstring was incorrect - {}",
            test_name
        );

        let expected_ret = expected_return.map(|(a, b)| (a.to_string(), b.to_string()));
        pretty_assertions::assert_eq!(
            ret,
            expected_ret,
            "return docstring was incorrect - {}",
            test_name
        );
    }

    #[test]
    fn docstrings_parse_correctly_from_various_formats() {
        assert_docstring_split(
            r#"
                ## Hello
                Arguments: 
                    * `arg1` - some docs
                    * `arg2` : some more docs
                # Returns
                    * `return` : return docs
            "#
            .trim(),
            "## Hello",
            &[("arg1", "some docs"), ("arg2", "some more docs")],
            Some(("return", "return docs")),
            "normal docstring",
        );
        assert_docstring_split(
            r#"
                Arguments: 
                    * `arg1` - some docs
                    * `arg2` : some more docs
                Returns
                    * `return` : return docs
            "#
            .trim(),
            "",
            &[("arg1", "some docs"), ("arg2", "some more docs")],
            Some(("return", "return docs")),
            "empty main docstring",
        );
        assert_docstring_split(
            r#"
                Arguments: 
                    * `arg1` - some docs
                    * `arg2` : some more docs
            "#
            .trim(),
            "",
            &[("arg1", "some docs"), ("arg2", "some more docs")],
            None,
            "no return docstring",
        );
        assert_docstring_split(
            r#"
                Returns
                    * `return` : return docs
            "#
            .trim(),
            r#"
                Returns
                    * `return` : return docs
            "#
            .trim(),
            &[],
            None,
            "no argument docstring",
        );
        assert_docstring_split(
            r#"
                ## Hello
            "#
            .trim(),
            "## Hello",
            &[],
            None,
            "no argument or return docstring",
        );
        // return first
        assert_docstring_split(
            r#"
                Returns
                    * `return` : return docs
                Arguments: 
                    * `arg1` - some docs
                    * `arg2` : some more docs
            "#
            .trim(),
            "",
            &[("arg1", "some docs"), ("arg2", "some more docs")],
            Some(("return", "return docs")),
            "return first",
        );
        // whitespace in between
        assert_docstring_split(
            r#"
                ## Hello


                Arguments: 
                    * `arg1` - some docs
                    * `arg2` : some more docs

                Returns
                    * `return` : return docs
            "#
            .trim(),
            "## Hello\n\n",
            &[("arg1", "some docs"), ("arg2", "some more docs")],
            Some(("return", "return docs")),
            "whitespace in between",
        );
    }

    #[test]
    fn test_serializes_as_expected() {
        let mut type_registry = TypeRegistry::default();

        #[derive(Reflect)]
        /// I am a struct
        struct GenericStructType<T> {
            /// hello from field
            field: usize,
            /// hello from field 2
            field2: T,
        }

        #[derive(Reflect)]
        /// I am a simple plain struct type
        struct PlainStructType {
            int_field: usize,
        }

        #[derive(Reflect)]
        /// I am a unit test type
        struct UnitType;

        #[derive(Reflect)]
        /// I am a tuple test type
        struct TupleStructType(pub usize, #[doc = "hello"] pub String);

        #[derive(Reflect)]
        enum EnumType {
            /// hello from variant
            Unit,
            /// hello from variant 2
            Struct {
                /// hello from field
                field: usize,
            },
            /// hello from variant 3
            TupleStruct(usize, #[doc = "asd"] String),
        }

        /// I am a generic type, which the builder is told about so my layout is described in terms of my parameter
        #[derive(Reflect)]
        struct OpaqueGenericType<T> {
            value: T,
            #[reflect(ignore)]
            phantom: std::marker::PhantomData<T>,
        }

        /// I hold an instantiation of a generic type
        #[derive(Reflect)]
        #[reflect(from_reflect = false)]
        struct HoldsOpaqueType {
            generic: OpaqueGenericType<usize>,
        }

        type_registry.register::<GenericStructType<usize>>();
        type_registry.register::<UnitType>();
        type_registry.register::<TupleStructType>();
        type_registry.register::<EnumType>();
        type_registry.register::<PlainStructType>();
        type_registry.register::<OpaqueGenericType<usize>>();
        type_registry.register::<HoldsOpaqueType>();

        let plain_struct_function_info = RegisteredFunction::new(
            FunctionScope::OnType(TypeId::of::<PlainStructType>()),
            "plain_struct_function",
            |_: R<PlainStructType>, _: usize| V::from(PlainStructType { int_field: 2 }),
        );

        let function_info = RegisteredFunction::new(
            FunctionScope::OnType(TypeId::of::<GenericStructType<usize>>()),
            "hello_world",
            |_: Reference, _: usize| 2usize,
        )
        .with_docs("hello docs");

        let function_with_complex_args_info = RegisteredFunction::new(
            FunctionScope::OnType(TypeId::of::<GenericStructType<usize>>()),
            "hello_world",
            |_: Reference, _: Vec<String>, _: Option<Vec<V<EnumType>>>| 2usize,
        )
        .with_arg_names(&["ref_", "list", "option_vec_ref_wrapper"])
        .with_docs(
            "Arguments: ".to_owned()
                + "\n"
                + " * `ref_`: I am some docs for argument 1"
                + "\n"
                + " * `list`: I am some docs for argument 2"
                + "\n"
                + " * `option_vec_ref_wrapper`: I am some docs for argument 3"
                + "\n"
                + "Returns: "
                + "\n"
                + " * `return`: I am some docs for the return type, I provide a name for the return value too",
        );

        let global_function_info = RegisteredFunction::new(
            FunctionScope::Builtin,
            "hello_world",
            |_: usize, _: Rest<ScriptValue>| 2usize,
        )
        .with_arg_names(&["arg1", "rest"]);

        let generic_function_info = RegisteredFunction::new(
            FunctionScope::OnType(TypeId::of::<HoldsOpaqueType>()),
            "swap_generic",
            |_: R<HoldsOpaqueType>, _: V<OpaqueGenericType<usize>>| {
                V::from(OpaqueGenericType::<usize> {
                    value: 0,
                    phantom: std::marker::PhantomData,
                })
            },
        );

        // TODO: restore the `ScriptData`, `FunctionOf` and `ByName` arguments once they are ported
        // /// The options of a function, passed by value
        // #[derive(bevy_mod_scripting_derive::ScriptData)]
        // #[script_data(
        //     bms_bindings_path = "bevy_mod_scripting_bindings",
        //     namespace = "ladfile_builder"
        // )]
        // #[allow(dead_code)]
        // struct OptionsStruct {
        //     name: String,
        //     callback: Option<bevy_mod_scripting_bindings::FunctionOf<fn(usize) -> bool>>,
        //     amount: Option<AmountEnum>,
        // }
        //
        // /// How much, by name or exactly
        // #[derive(bevy_mod_scripting_derive::ScriptData)]
        // #[script_data(
        //     bms_bindings_path = "bevy_mod_scripting_bindings",
        //     namespace = "ladfile_builder"
        // )]
        // #[allow(dead_code)]
        // enum AmountEnum {
        //     Named(bevy_mod_scripting_bindings::ByName<NamedEnum>),
        //     Exact(usize),
        // }
        //
        // #[derive(Reflect)]
        // enum NamedEnum {
        //     First,
        //     SecondVariant,
        // }
        //
        // let typed_function = |_: OptionsStruct,
        //                       _: bevy_mod_scripting_bindings::ByName<NamedEnum>,
        //                       _: bevy_mod_scripting_bindings::ValueOf<
        //     A,
        //     bevy_mod_scripting_bindings::ScriptValue,
        // >| {
        //     // a generic type of whatever value was passed
        //     V::new(OpaqueGenericType::<A> {
        //         value: A,
        //         phantom: std::marker::PhantomData,
        //     })
        // };
        // let typed_function_info = typed_function
        //     .get_function_info("typed_arguments".into(), FunctionScope::Builtin)
        //     .with_arg_names(&["options", "name", "value"]);

        // a generic type of whatever value was passed
        let typed_function_info = RegisteredFunction::new(
            FunctionScope::Builtin,
            "typed_arguments",
            |_: bevy_mod_scripting_bindings::ValueOf<A, ScriptValue>| {
                V::from(OpaqueGenericType::<A> {
                    value: A,
                    phantom: std::marker::PhantomData,
                })
            },
        )
        .with_arg_names(&["value"]);

        let mut lad_file = LadFileBuilder::new(&type_registry)
            .set_description("## Hello gentlemen\n I am  markdown file.\n - hello\n - world")
            .set_sorted(true)
            .add_generic_type::<OpaqueGenericType<A>>(
                "ladfile_builder",
                &["T"],
                "I am the documentation of a generic type.",
            )
            .unwrap()
            .add_function_info(&generic_function_info)
            .add_type::<OpaqueGenericType<usize>>()
            .add_type::<HoldsOpaqueType>()
            .add_function_info(&plain_struct_function_info)
            .add_function_info(&function_info)
            .add_function_info(&global_function_info)
            .add_function_info(&function_with_complex_args_info)
            .add_function_info(&typed_function_info)
            .add_type::<GenericStructType<usize>>()
            .add_type::<UnitType>()
            .add_type::<TupleStructType>()
            .add_type::<PlainStructType>()
            .add_type_info(EnumType::type_info())
            .add_namespace_value_of::<V<GenericStructType<usize>>>(
                "ladfile_builder",
                "my_static_instance",
            )
            .add_namespace_value_of::<Vec<V<UnitType>>>("ladfile_builder", "my_non_static_instance")
            .add_namespace_value_of::<HashMap<String, bevy_mod_scripting_bindings::Union<String, String>>>(
                "ladfile_builder",
                "map",
            )
            .build();

        // normalize the version so we don't have to update it every time
        lad_file.version = "{{version}}".into();
        let mut serialized = serialize_lad_file(&lad_file, true).unwrap();

        normalize_file(&mut serialized);

        if std::env::var("BLESS_MODE").is_ok() {
            let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
            let path_to_test_assets = std::path::Path::new(&manifest_dir)
                .join("..")
                .join("ladfile")
                .join("test_assets");

            println!("Blessing test file at {path_to_test_assets:?}");
            std::fs::write(path_to_test_assets.join("test.lad.json"), &serialized).unwrap();
            panic!("Blessed test file, please rerun the test");
        }

        let mut expected = ladfile::EXAMPLE_LADFILE.to_string();
        normalize_file(&mut expected);

        pretty_assertions::assert_eq!(serialized.trim(), expected.trim(),);
    }

    #[test]
    fn test_asset_deserializes_correctly() {
        let asset = ladfile::EXAMPLE_LADFILE.to_string();
        let deserialized = parse_lad_file(&asset).unwrap();
        assert_eq!(deserialized.version, "{{version}}");
    }

    #[test]
    fn test_nested_unregistered_generic_is_removed() {
        let mut type_registry = TypeRegistry::default();

        #[derive(Reflect)]
        #[reflect(no_field_bounds, from_reflect = false)]
        struct StructType<T> {
            #[reflect(ignore)]
            phantom: std::marker::PhantomData<T>,
        }

        #[derive(Reflect)]
        struct Blah;

        type_registry.register::<StructType<Blah>>();

        let lad_file = LadFileBuilder::new_empty(&type_registry)
            .set_sorted(true)
            .set_exclude_including_unregistered(true)
            .add_type::<StructType<Blah>>()
            .build();

        assert_eq!(lad_file.types.len(), 0);

        // as is an instantiation of a declared generic type, which isn't a type
        let lad_file = LadFileBuilder::new_empty(&type_registry)
            .set_exclude_including_unregistered(true)
            .add_generic_type::<StructType<A>>("test", &["T"], "")
            .unwrap()
            .add_type::<StructType<Blah>>()
            .build();

        assert_eq!(lad_file.types.len(), 0);
        assert!(
            lad_file.generic_types.is_empty(),
            "{:?}",
            lad_file.generic_types
        );
    }

    #[test]
    fn bound_handles_are_documented_as_the_handle_of_the_asset_type() {
        use bevy_asset::{Asset, Handle, ReflectAsset};
        use bevy_mod_scripting_bindings::{
            StaticTypeRef,
            function::generics::{TypeOf, ValueOf},
        };

        #[derive(Asset, Reflect)]
        struct TestAsset;
        #[derive(Reflect)]
        struct NotAnAsset;
        #[derive(Asset, bevy_reflect::TypePath)]
        struct NotReflected;

        let mut type_registry = TypeRegistry::default();
        type_registry.register::<NotAnAsset>();
        type_registry.register::<TestAsset>();
        type_registry.register::<Handle<TestAsset>>();
        type_registry.register::<Handle<NotReflected>>();
        type_registry.register_type_data::<TestAsset, ReflectAsset>();

        // a function generic over the type it is called on, bound to the asset type
        let load =
            |_: TypeOf<StaticTypeRef, A>, _path: String| -> ValueOf<Handle<A>> { unreachable!() };
        let info = RegisteredFunction::new(FunctionScope::Builtin, "load", load);

        let mut builder = LadFileBuilder::new_empty(&type_registry);
        builder
            .add_generic_type::<Handle<A>>("test", &["A"], "")
            .unwrap();
        let asset = builder.lad_id_from_type_id(TypeId::of::<TestAsset>());
        // `Handle<NotAnAsset>` isn't registered, so the function isn't documented on it
        let lad_file = builder
            .add_function_info_bound_to(&info, NotAnAsset::type_info())
            .add_function_info_bound_to(&info, TestAsset::type_info())
            .add_type::<Handle<NotReflected>>()
            .build();
        assert_eq!(lad_file.functions.len(), 1);

        // an asset type which isn't reflected is still named by its path, as a type scripts can't import
        let handle =
            &lad_file.generic_types[&LadTypeId::new_string_id("bevy_asset::handle::Handle".into())];
        let not_reflected =
            LadTypeId::new_string_id(<NotReflected as bevy_reflect::TypePath>::type_path().into());
        assert!(
            handle
                .instantiations
                .iter()
                .any(|i| i.args == vec![LadTypeKind::Val(not_reflected.clone().into())]),
            "{:?}",
            handle.instantiations
        );
        let opaque = lad_file
            .get_reference_type(&not_reflected)
            .expect("the type is in the file");
        assert_eq!(opaque.identifier, "NotReflected");
        assert!(!opaque.metadata.is_reflect);
        assert!(
            lad_file
                .namespaces
                .values()
                .all(|n| !n.types.values().any(|id| id == &not_reflected))
        );
        let function = lad_file
            .functions
            .values()
            .next()
            .expect("the function is added");

        // the parameter is fixed to the asset type, so the handle is the generic type applied to it
        assert!(function.generics.is_empty(), "{:?}", function.generics);
        assert_eq!(
            function.return_type.kind,
            LadTypeKind::Val(LadNamedType::Generic {
                generic_type: LadTypeId::new_string_id("bevy_asset::handle::Handle".into()),
                args: vec![LadTypeKind::Val(asset.into())],
            })
        );
    }

    #[test]
    fn type_kinds_come_from_the_type_data() {
        use bevy_asset::{Asset, ReflectAsset};
        use bevy_ecs::{bundle::Bundle, component::Component};

        #[derive(Component, Reflect, Default)]
        #[reflect(Component)]
        struct KindComponent;
        #[derive(Bundle, Reflect, Default)]
        #[reflect(Bundle)]
        struct KindBundle {
            component: KindComponent,
        }
        #[derive(Asset, Reflect)]
        struct KindAsset;

        let mut type_registry = TypeRegistry::default();
        type_registry.register::<KindComponent>();
        type_registry.register::<KindBundle>();
        type_registry.register::<KindAsset>();
        type_registry.register_type_data::<KindAsset, ReflectAsset>();

        let lad_file = LadFileBuilder::new_empty(&type_registry)
            .add_type::<KindComponent>()
            .add_type::<KindBundle>()
            .add_type::<KindAsset>()
            .build();
        let kinds = |identifier: &str| {
            let metadata = &lad_file
                .reference_types()
                .find(|(_, t)| t.identifier == identifier)
                .expect("the type is added")
                .1
                .metadata;
            (
                metadata.is_component,
                metadata.is_resource,
                metadata.is_bundle,
                metadata.is_asset,
            )
        };

        assert_eq!(kinds("KindComponent"), (true, false, false, false));
        assert_eq!(kinds("KindBundle"), (false, false, true, false));
        assert_eq!(kinds("KindAsset"), (false, false, false, true));
    }

    // Every variant of the kind enum is listed exactly once here. The name lookup is an exhaustive match, so adding a variant
    // does not compile until it is listed, and `every_kind_is_documented_by_fields_or_arguments` fails until it is exercised.
    macro_rules! variant_names {
        ($ty:ident, $all:ident, $name:ident: $($variant:ident),+) => {
            const $all: &[&str] = &[$(stringify!($variant)),+];

            fn $name(value: &$ty) -> &'static str {
                match value {
                    $($ty::$variant { .. } => stringify!($variant)),+
                }
            }
        };
    }

    variant_names!(
        LadTypeKind, ALL_LAD_KINDS, lad_kind_name:
        Ref, Mut, Val, Option, Vec, HashMap, HashSet, InteropResult, Tuple, UntypedTuple,
        TupleWithRest, Array, Primitive, Union, Unknown, Fields, Type, Function, Literal
    );

    /// Records every kind found anywhere in the given kind
    fn collect_kinds(kind: &LadTypeKind, seen: &mut std::collections::BTreeSet<&'static str>) {
        seen.insert(lad_kind_name(kind));
        match kind {
            LadTypeKind::Option(inner)
            | LadTypeKind::Vec(inner)
            | LadTypeKind::HashSet(inner)
            | LadTypeKind::InteropResult(inner)
            | LadTypeKind::Array(inner, _) => collect_kinds(inner, seen),
            LadTypeKind::HashMap(key, value) => {
                collect_kinds(key, seen);
                collect_kinds(value, seen);
            }
            LadTypeKind::Tuple(inner) | LadTypeKind::Union(inner) => {
                inner.iter().for_each(|kind| collect_kinds(kind, seen))
            }
            LadTypeKind::TupleWithRest { head, rest } => {
                head.iter().for_each(|kind| collect_kinds(kind, seen));
                collect_kinds(rest, seen);
            }
            LadTypeKind::Type { erased, .. } => collect_kinds(erased, seen),
            LadTypeKind::Function { params, returns } => {
                params.iter().for_each(|kind| collect_kinds(kind, seen));
                collect_kinds(returns, seen);
            }
            LadTypeKind::Ref(_)
            | LadTypeKind::Mut(_)
            | LadTypeKind::Val(_)
            | LadTypeKind::UntypedTuple
            | LadTypeKind::Primitive(_)
            | LadTypeKind::Unknown(_)
            | LadTypeKind::Literal(_)
            | LadTypeKind::Fields { .. } => {}
        }
    }

    #[derive(bevy_asset::Asset, Reflect)]
    struct FieldAsset;

    #[derive(Reflect)]
    struct FieldValue;

    #[derive(Reflect)]
    struct FieldUnregistered;

    /// One field for each way a field can be typed, the registry is expected to know all of them but `FieldUnregistered`.
    #[derive(Reflect)]
    struct AllFieldKinds {
        primitive: f32,
        value: FieldValue,
        unregistered: FieldUnregistered,
        vec: Vec<i32>,
        map: bevy_platform::collections::HashMap<String, f32>,
        set: bevy_platform::collections::HashSet<i32>,
        array: [u8; 4],
        option: Option<String>,
        result: Result<i32, String>,
        tuple: (i32, String),
        handle: bevy_asset::Handle<FieldAsset>,
        nested: Vec<bevy_platform::collections::HashSet<Option<i32>>>,
    }

    fn field_test_registry() -> TypeRegistry {
        use bevy_platform::collections::{HashMap, HashSet};

        let mut registry = TypeRegistry::default();
        registry.register::<FieldValue>();
        registry.register::<Vec<i32>>();
        registry.register::<HashMap<String, f32>>();
        registry.register::<HashSet<i32>>();
        registry.register::<[u8; 4]>();
        registry.register::<Option<String>>();
        registry.register::<Result<i32, String>>();
        registry.register::<(i32, String)>();
        registry.register::<Vec<HashSet<Option<i32>>>>();
        registry.register::<FieldAsset>();
        registry.register::<bevy_asset::Handle<FieldAsset>>();
        registry.register_type_data::<FieldAsset, bevy_asset::ReflectAsset>();
        registry
    }

    /// The kinds of all the fields of `AllFieldKinds`, by field name, as documented in the LAD file.
    fn documented_field_kinds(
        registry: &TypeRegistry,
    ) -> (
        HashMap<String, LadTypeKind>,
        impl FnMut(TypeId) -> LadTypeId + use<'_>,
    ) {
        let mut builder = LadFileBuilder::new_empty(registry);
        builder.add_type::<AllFieldKinds>();
        let lad_file = builder.build();

        let layout = lad_file
            .reference_types()
            .find(|(_, ty)| ty.identifier == "AllFieldKinds")
            .map(|(_, ty)| ty.layout.clone())
            .expect("the type is added");
        let LadTypeLayout::MonoVariant(LadVariant::Struct { fields, .. }) = layout else {
            panic!("expected a struct, got {layout:?}");
        };

        (
            fields
                .into_iter()
                .map(|field| (field.name, field.type_))
                .collect(),
            move |type_id| builder.lad_id_from_type_id(type_id),
        )
    }

    #[test]
    fn fields_are_documented_with_the_kind_of_their_reflected_type() {
        use LadTypeKind as Kind;
        use bevy_mod_scripting_bindings_domain::ReflectionPrimitiveKind as Primitive;

        let registry = field_test_registry();
        let (kinds, mut id) = documented_field_kinds(&registry);

        let expected = [
            ("primitive", Kind::Primitive(Primitive::F32)),
            ("value", Kind::Val(id(TypeId::of::<FieldValue>()).into())),
            // fields are described from their own type information, which registering their type registers
            (
                "unregistered",
                Kind::Val(id(TypeId::of::<FieldUnregistered>()).into()),
            ),
            ("vec", Kind::Vec(Box::new(Kind::Primitive(Primitive::I32)))),
            (
                "map",
                Kind::HashMap(
                    Box::new(Kind::Primitive(Primitive::String)),
                    Box::new(Kind::Primitive(Primitive::F32)),
                ),
            ),
            (
                "set",
                Kind::HashSet(Box::new(Kind::Primitive(Primitive::I32))),
            ),
            (
                "array",
                Kind::Array(Box::new(Kind::Primitive(Primitive::U8)), 4),
            ),
            (
                "option",
                Kind::Option(Box::new(Kind::Primitive(Primitive::String))),
            ),
            (
                "result",
                Kind::InteropResult(Box::new(Kind::Primitive(Primitive::I32))),
            ),
            (
                "tuple",
                Kind::Tuple(vec![
                    Kind::Primitive(Primitive::I32),
                    Kind::Primitive(Primitive::String),
                ]),
            ),
            // the same as the documentation of a bound handle
            (
                "handle",
                Kind::Val(id(TypeId::of::<bevy_asset::Handle<FieldAsset>>()).into()),
            ),
            (
                "nested",
                Kind::Vec(Box::new(Kind::HashSet(Box::new(Kind::Option(Box::new(
                    Kind::Primitive(Primitive::I32),
                )))))),
            ),
        ];

        assert_eq!(
            kinds.len(),
            expected.len(),
            "a field of `AllFieldKinds` has no expectation"
        );
        for (field, expected) in expected {
            pretty_assertions::assert_eq!(
                kinds.get(field),
                Some(&expected),
                "the field `{field}` is documented incorrectly"
            );
        }
    }

    // TODO: restore once `ScriptData` and `ByName` are ported
    // /// Named by its unit variants, the variant with a field can't be named
    // #[derive(Reflect)]
    // enum NamedVariants {
    //     Unit,
    //     OtherUnit,
    //     WithField(f32),
    // }
    //
    // /// Passed by value, as a map of its fields
    // #[derive(bevy_mod_scripting_derive::ScriptData)]
    // #[script_data(bms_bindings_path = "bevy_mod_scripting_bindings", namespace = "test")]
    // #[allow(dead_code)]
    // struct PassedStruct {
    //     required: f32,
    //     optional: Option<String>,
    //     amount: Option<PassedAmount>,
    // }
    //
    // /// An amount, which holds itself
    // #[derive(bevy_mod_scripting_derive::ScriptData)]
    // #[script_data(bms_bindings_path = "bevy_mod_scripting_bindings", namespace = "test")]
    // #[allow(dead_code)]
    // enum PassedAmount {
    //     Named(bevy_mod_scripting_bindings::ByName<NamedVariants>),
    //     Exact(f32),
    //     Many(Vec<PassedAmount>),
    // }
    //
    // #[test]
    // fn structs_passed_by_value_are_types_of_their_fields() {
    //     let registry = field_test_registry();
    //     let mut builder = LadFileBuilder::new_empty(&registry);
    //     builder.add_through_type_info(&PassedStruct::through_type_info());
    //     let file = builder.build();
    //
    //     // an enum is a named union of its variants' types, which can hold itself, and values of it are of that type
    //     use bevy_mod_scripting_bindings_domain::ReflectionPrimitiveKind as Primitive;
    //     let amount = LadTypeId::new_string_id("ladfile_builder::test::PassedAmount".into());
    //     let Some(LadType::Data(LadDataType {
    //         identifier,
    //         documentation,
    //         shape: LadDataShape::Union(kinds),
    //         ..
    //     })) = file.types.get(&amount)
    //     else {
    //         panic!("the enum is a data union of the file");
    //     };
    //     assert_eq!(
    //         (identifier.as_str(), documentation.as_deref()),
    //         ("PassedAmount", Some("An amount, which holds itself"))
    //     );
    //     assert_eq!(
    //         kinds,
    //         &[
    //             LadTypeKind::Literal("Unit".into()),
    //             LadTypeKind::Literal("OtherUnit".into()),
    //             LadTypeKind::Primitive(Primitive::F32),
    //             LadTypeKind::Vec(Box::new(LadTypeKind::Val(amount.clone().into()))),
    //         ]
    //     );
    //
    //     let Some(LadType::Data(definition)) = file.types.get(&LadTypeId::new_string_id(
    //         "ladfile_builder::test::PassedStruct".into(),
    //     )) else {
    //         panic!("the struct is a data type of the file");
    //     };
    //     assert_eq!(
    //         (
    //             definition.identifier.as_str(),
    //             definition.namespace.as_str(),
    //             definition.documentation.as_deref(),
    //         ),
    //         (
    //             "PassedStruct",
    //             "test",
    //             Some("Passed by value, as a map of its fields"),
    //         )
    //     );
    //     let LadDataShape::Fields(fields) = &definition.shape else {
    //         panic!("the struct is a map of its fields");
    //     };
    //     let fields: Vec<_> = fields
    //         .iter()
    //         .map(|f| (f.name.as_str(), &f.type_, f.has_default))
    //         .collect();
    //     assert_eq!(
    //         fields,
    //         [
    //             ("required", &LadTypeKind::Primitive(Primitive::F32), false),
    //             (
    //                 "optional",
    //                 &LadTypeKind::Option(Box::new(LadTypeKind::Primitive(Primitive::String))),
    //                 true
    //             ),
    //             (
    //                 "amount",
    //                 &LadTypeKind::Option(Box::new(LadTypeKind::Val(amount.into()))),
    //                 true
    //             ),
    //         ]
    //     );
    //     // it can't be imported, as it isn't reflected
    //     assert!(
    //         file.namespaces
    //             .get("test")
    //             .is_none_or(|n| n.types.is_empty())
    //     );
    // }

    /// The kinds which can only come from the signature of a function, as fields are always plain values
    fn documented_argument_kinds(
        registry: &TypeRegistry,
    ) -> Vec<(&'static str, LadTypeKind, LadTypeKind)> {
        use LadTypeKind as Kind;
        use ScriptTypeDescriptor as Script;
        use bevy_mod_scripting_bindings::{FromArg, Union, V, function::generics::TypeOf};
        use bevy_mod_scripting_bindings_domain::ReflectionPrimitiveKind as Primitive;

        let mut builder = LadFileBuilder::new_empty(registry);
        let value = builder.lad_id_from_type_id(TypeId::of::<FieldValue>());

        let cases = vec![
            (
                "ref",
                Script::Ref(FieldValue::type_info()),
                Kind::Ref(value.clone().into()),
            ),
            (
                "mut",
                Script::Mut(FieldValue::type_info()),
                Kind::Mut(value.clone().into()),
            ),
            (
                "val",
                <V<FieldValue> as FromArg>::script_type(),
                Kind::Val(value.clone().into()),
            ),
            (
                "union",
                <Union<V<FieldValue>, f32> as FromArg>::script_type(),
                Kind::Union(vec![
                    Kind::Val(value.clone().into()),
                    Kind::Primitive(Primitive::F32),
                ]),
            ),
            (
                "variadic tuple",
                Script::Rest(Box::new(Script::Any)),
                Kind::UntypedTuple,
            ),
            (
                "tuple with rest",
                Script::Rest(Box::new(<f32 as FromArg>::script_type())),
                Kind::TupleWithRest {
                    head: Vec::new(),
                    rest: Box::new(Kind::Primitive(Primitive::F32)),
                },
            ),
            (
                "type of a parameter",
                <TypeOf<V<FieldValue>, A> as FromArg>::script_type(),
                Kind::Type {
                    of: marker_param(<A as bevy_reflect::TypePath>::type_path()),
                    erased: Box::new(Kind::Val(value.clone().into())),
                },
            ),
            (
                "type info",
                Script::Primitive(FieldValue::type_info()),
                Kind::Unknown(value),
            ),
            (
                "function",
                Script::Function,
                Kind::Primitive(Primitive::DynamicFunction),
            ),
            (
                "reference",
                <Reference as FromArg>::script_type(),
                Kind::Primitive(Primitive::ReflectReference),
            ),
            // TODO: the cases of `BoundFields`, `FunctionOf`, `ByName` and `ScriptData`, once they are ported
            // (
            //     "fields",
            //     BoundFields::through_type_info().bind_placeholders(FieldValue::type_info(), None),
            //     Kind::Fields {
            //         of: value.clone().into(),
            //         variant: None,
            //     },
            // ),
            // (
            //     "fields of a variant",
            //     BoundFields::through_type_info()
            //         .bind_placeholders(FieldValue::type_info(), Some("Variant")),
            //     Kind::Fields {
            //         of: value.clone().into(),
            //         variant: Some(Cow::Borrowed("Variant")),
            //     },
            // ),
            // (
            //     "function",
            //     bevy_mod_scripting_bindings::FunctionOf::<fn(V<FieldValue>, f32) -> bool>::through_type_info(),
            //     Kind::Function {
            //         params: vec![
            //             Kind::Val(value.into()),
            //             Kind::Primitive(Primitive::F32),
            //         ],
            //         returns: Box::new(Kind::Primitive(Primitive::Bool)),
            //     },
            // ),
            // (
            //     "name",
            //     bevy_mod_scripting_bindings::ByName::<NamedVariants>::through_type_info(),
            //     Kind::Union(vec![
            //         Kind::Literal("Unit".into()),
            //         Kind::Literal("OtherUnit".into()),
            //     ]),
            // ),
            // (
            //     "struct passed by value",
            //     PassedStruct::through_type_info(),
            //     Kind::Fields {
            //         of: LadTypeId::new_string_id(
            //             "ladfile_builder::test::PassedStruct".into(),
            //         )
            //         .into(),
            //         variant: None,
            //     },
            // ),
        ];

        cases
            .into_iter()
            .map(|(name, script_type, expected)| {
                (name, builder.lad_type_kind(&script_type), expected)
            })
            .collect()
    }

    #[test]
    fn arguments_are_documented_with_the_kind_of_their_signature() {
        let registry = field_test_registry();
        for (case, actual, expected) in documented_argument_kinds(&registry) {
            pretty_assertions::assert_eq!(actual, expected, "{case} is documented incorrectly");
        }
    }

    #[test]
    fn every_kind_is_documented_by_fields_or_arguments() {
        let registry = field_test_registry();
        let mut seen = std::collections::BTreeSet::new();

        let (field_kinds, _) = documented_field_kinds(&registry);
        for kind in field_kinds.values() {
            collect_kinds(kind, &mut seen);
        }
        for (_, kind, _) in documented_argument_kinds(&registry) {
            collect_kinds(&kind, &mut seen);
        }
        // parameters only appear in the layouts of generic types
        let (file, _) = one_param_file();
        for generic_type in file.generic_types.values() {
            generic_type.layout.for_each_variant(
                |variant, _| {
                    if let LadVariant::Struct { fields, .. } = variant {
                        fields
                            .iter()
                            .for_each(|f| collect_kinds(&f.type_, &mut seen));
                    }
                },
                (),
            );
        }

        // came from the removed `ScriptData`, `FunctionOf` and `ByName` parameters, no signature produces them now
        let not_produced = ["Fields", "Function", "Literal"];
        let missing: Vec<_> = ALL_LAD_KINDS
            .iter()
            .filter(|kind| !seen.contains(*kind) && !not_produced.contains(kind))
            .collect();
        assert!(
            missing.is_empty(),
            "kinds which neither the fields nor the arguments tests document: {missing:?}"
        );
    }

    #[derive(Reflect)]
    #[reflect(no_field_bounds, from_reflect = false)]
    struct TwoParams<P, Q> {
        #[reflect(ignore)]
        phantom: std::marker::PhantomData<(P, Q)>,
    }

    /// A generic type with fields of its parameter, nested in other types, and of other types
    #[derive(Reflect)]
    #[reflect(from_reflect = false)]
    struct OneParam<T> {
        value: T,
        list: Vec<T>,
        count: usize,
    }

    /// A generic type using its parameter where reflection only exposes type ids, and in other generic types
    #[derive(Reflect)]
    #[reflect(from_reflect = false)]
    struct NestedParam<
        T: bevy_asset::Asset
            + Eq
            + std::hash::Hash
            + bevy_reflect::FromReflect
            + bevy_reflect::GetTypeRegistration
            + Typed,
    > {
        set: bevy_platform::collections::HashSet<T>,
        nested: OneParam<T>,
        handle: bevy_asset::Handle<T>,
        handles: Vec<bevy_asset::Handle<T>>,
    }

    #[test]
    fn generic_types_are_declared_with_markers_in_place_of_their_parameters() {
        let registry = TypeRegistry::default();
        let mut builder = LadFileBuilder::new_empty(&registry);

        // each parameter has to be instantiated with a marker of its own
        let error = builder
            .add_generic_type::<OneParam<usize>>("test", &["T"], "")
            .err()
            .unwrap();
        assert!(
            error.contains("does not instantiate `T` with a registered marker"),
            "{error}"
        );
        let error = builder
            .add_generic_type::<TwoParams<A, A>>("test", &["P", "Q"], "")
            .err()
            .unwrap();
        assert!(
            error.contains("more than one parameter with the same marker"),
            "{error}"
        );
        // and named by the registration
        let error = builder
            .add_generic_type::<OneParam<A>>("test", &[], "")
            .err()
            .unwrap();
        assert!(
            error.contains("has 1 generic parameters, but 0 names"),
            "{error}"
        );

        // nothing was declared by the failed attempts
        assert!(
            builder
                .add_generic_type::<OneParam<A>>("test", &["T"], "")
                .is_ok()
        );
        assert_eq!(builder.generic_types.len(), 1);
    }

    /// The generic type `OneParam<T>`, declared and instantiated as `OneParam<f32>`, and the layout reflection gives `OneParam<f32>`
    fn one_param_file() -> (LadFile, LadTypeLayout) {
        let mut registry = TypeRegistry::default();
        registry.register::<OneParam<f32>>();
        registry.register::<Vec<f32>>();
        registry.register::<TwoParams<usize, f32>>();
        let mut builder = LadFileBuilder::new_empty(&registry);
        builder
            .add_generic_type::<OneParam<A>>("params", &["T"], "docs")
            .unwrap()
            .add_type::<OneParam<f32>>()
            .add_type::<TwoParams<usize, f32>>();
        let reflected = builder.lad_layout_from_type_info(OneParam::<f32>::type_info());
        (builder.build(), reflected)
    }

    #[test]
    fn generic_types_describe_their_layout_in_terms_of_their_parameter() {
        let (file, reflected) = one_param_file();

        // instantiations match by path and number of parameters, and are recorded on the generic type rather than being types
        assert_eq!(file.generic_types.len(), 1);
        let (generic_id, generic_type) = file.generic_types.iter().next().unwrap();
        assert!(file.types.values().all(|t| t.identifier() != "OneParam"));
        assert!(file.types.values().any(|t| t.identifier() == "TwoParams"));
        let f32_kind = LadTypeKind::Primitive(ReflectionPrimitiveKind::F32);
        let [instantiation] = generic_type.instantiations.as_slice() else {
            panic!(
                "expected one instantiation, got {:?}",
                generic_type.instantiations
            );
        };
        assert_eq!(instantiation.args, std::slice::from_ref(&f32_kind));
        assert_eq!(
            file.get_instantiation(generic_id, std::slice::from_ref(&f32_kind)),
            Some(instantiation)
        );

        // the parameter is named by the registration, and the fields of its type are the parameter
        assert_eq!(generic_type.params, ["T"]);
        assert_eq!(generic_type.identifier, "OneParam");
        assert_eq!(generic_type.documentation.as_deref(), Some("docs"));
        // in the namespace it is declared with
        assert_eq!(generic_type.namespace, "params");
        let LadTypeLayout::MonoVariant(LadVariant::Struct { fields, .. }) = &generic_type.layout
        else {
            panic!("expected a struct, got {:?}", generic_type.layout);
        };
        let param = || LadTypeKind::Val(LadNamedType::Param { param: "T".into() });
        let kinds: Vec<_> = fields.iter().map(|f| (f.name.as_str(), &f.type_)).collect();
        assert_eq!(
            kinds,
            [
                ("value", &param()),
                ("list", &LadTypeKind::Vec(Box::new(param()))),
                (
                    "count",
                    &LadTypeKind::Primitive(ReflectionPrimitiveKind::Usize)
                ),
            ]
        );

        // and the instantiation is the generic type with the parameter replaced by its argument, by name
        let mut declared = generic_type.layout.clone();
        declared.replace_param("U", &f32_kind);
        assert_eq!(declared, generic_type.layout);
        declared.replace_param("T", &f32_kind);
        assert_eq!(field_kinds(&declared), field_kinds(&reflected));

        // sets only expose the type id of their values, which the registry knows for the registered marker,
        // declared generic types are applied to the parameter, and undeclared ones can't be, so they stay instantiated with the marker
        let mut registry = TypeRegistry::default();
        registry.register::<A>();
        let mut builder = LadFileBuilder::new_empty(&registry);
        // declared before `Handle`, which its layout names all the same
        builder
            .add_generic_type::<NestedParam<A>>("test", &["T"], "")
            .unwrap()
            .add_generic_type::<bevy_asset::Handle<A>>("test", &["A"], "")
            .unwrap();
        let LadTypeLayout::MonoVariant(LadVariant::Struct { fields, .. }) =
            builder.make_or_get_generic_layout(0)
        else {
            panic!("expected a struct");
        };
        assert_eq!(fields[0].type_, LadTypeKind::HashSet(Box::new(param())));
        let undeclared = builder.lad_id_from_type_id(TypeId::of::<OneParam<A>>());
        assert_eq!(fields[1].type_, LadTypeKind::Val(undeclared.into()));
        let handle_of_param = LadNamedType::Generic {
            generic_type: LadTypeId::new_string_id("bevy_asset::handle::Handle".into()),
            args: vec![param()],
        };
        assert_eq!(fields[2].type_, LadTypeKind::Val(handle_of_param.clone()));
        assert_eq!(
            fields[3].type_,
            LadTypeKind::Vec(Box::new(LadTypeKind::Val(handle_of_param)))
        );
    }
}
