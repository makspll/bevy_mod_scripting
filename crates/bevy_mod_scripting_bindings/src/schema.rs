//! Schemas of script components: data stored inline as a C struct, see `register_new_component`.
//!
//! ```text
//! register_new_component("script.game", "Bouncy", nil, { restitution = "f64", left = "i32" })
//!   -> the component is `struct { struct { int32_t left; double restitution; } data; }`, fields sorted by name
//! ```
//!
//! References resolve schema paths to typed leaves ([`SchemaType::resolve`]): `bouncy.data.left` is a `&i32` into the
//! component, overlay fields are their Rust type (i.e. `glam::Vec3`). Structs and arrays have no Rust type: they are
//! [`ScriptStruct`] references, read and written whole as [`ScriptValue`]s. On LuaJIT they are views.

use std::{alloc::Layout, any::TypeId, ptr::NonNull, sync::Arc};

use bevy_mod_scripting_ffi::{FfiField, ReflectFfiField};
use bevy_reflect::{PartialReflect, Reflect, TypeRegistry, std_traits::ReflectDefault};

use crate::{
    InteropError, ReferencePart, ReflectReference, ScriptValue, WorldExtensions, WorldGuard,
};

/// The type references to structs and arrays of schema'd script components stand for: they have no Rust type.
#[derive(Reflect, Clone, Copy, Debug, Default)]
#[reflect(opaque, Default)]
pub struct ScriptStruct;

/// A scalar field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchemaScalar {
    /// `"f32"`
    F32,
    /// `"f64"`
    F64,
    /// `"i32"`
    I32,
    /// `"i64"`
    I64,
    /// `"u32"`
    U32,
    /// `"bool"`
    Bool,
}

impl SchemaScalar {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "f32" => Self::F32,
            "f64" => Self::F64,
            "i32" => Self::I32,
            "i64" => Self::I64,
            "u32" => Self::U32,
            "bool" => Self::Bool,
            _ => return None,
        })
    }

    /// The C type.
    pub fn c_name(self) -> &'static str {
        match self {
            Self::F32 => <f32 as FfiField>::C_DECL.name,
            Self::F64 => <f64 as FfiField>::C_DECL.name,
            Self::I32 => <i32 as FfiField>::C_DECL.name,
            Self::I64 => <i64 as FfiField>::C_DECL.name,
            Self::U32 => <u32 as FfiField>::C_DECL.name,
            Self::Bool => <bool as FfiField>::C_DECL.name,
        }
    }

    fn layout(self) -> Layout {
        match self {
            Self::F32 => Layout::new::<f32>(),
            Self::F64 => Layout::new::<f64>(),
            Self::I32 => Layout::new::<i32>(),
            Self::I64 => Layout::new::<i64>(),
            Self::U32 => Layout::new::<u32>(),
            Self::Bool => Layout::new::<bool>(),
        }
    }

    /// A reference to the scalar at `ptr`.
    ///
    /// # Safety
    /// `ptr` points to an aligned scalar of this kind, valid and not mutably aliased for `'a`.
    unsafe fn reflect<'a>(self, ptr: *const u8) -> &'a dyn PartialReflect {
        // Safety: promised by the caller
        unsafe {
            match self {
                Self::F32 => &*ptr.cast::<f32>(),
                Self::F64 => &*ptr.cast::<f64>(),
                Self::I32 => &*ptr.cast::<i32>(),
                Self::I64 => &*ptr.cast::<i64>(),
                Self::U32 => &*ptr.cast::<u32>(),
                Self::Bool => &*ptr.cast::<bool>(),
            }
        }
    }

    /// A mutable reference to the scalar at `ptr`.
    ///
    /// # Safety
    /// `ptr` points to an aligned scalar of this kind, valid and not aliased for `'a`.
    unsafe fn reflect_mut<'a>(self, ptr: *mut u8) -> &'a mut dyn PartialReflect {
        // Safety: promised by the caller
        unsafe {
            match self {
                Self::F32 => &mut *ptr.cast::<f32>(),
                Self::F64 => &mut *ptr.cast::<f64>(),
                Self::I32 => &mut *ptr.cast::<i32>(),
                Self::I64 => &mut *ptr.cast::<i64>(),
                Self::U32 => &mut *ptr.cast::<u32>(),
                Self::Bool => &mut *ptr.cast::<bool>(),
            }
        }
    }
}

/// A field of a [`SchemaType::Struct`].
#[derive(Debug)]
pub struct SchemaField {
    /// Its name.
    pub name: String,
    /// Its type.
    pub ty: SchemaType,
    /// Its offset in the struct.
    pub offset: usize,
}

/// The type of (a part of) a script component's data.
#[derive(Debug)]
pub enum SchemaType {
    /// A number or boolean.
    Scalar(SchemaScalar),
    /// A registered type with an overlay (`ReflectFfiField`, so it's `Copy`), by its type path.
    Overlay {
        /// The type.
        type_id: TypeId,
        /// Its overlay.
        overlay: ReflectFfiField,
        /// The bytes of its default value.
        default: Box<[u8]>,
    },
    /// Up to `capacity` items: `struct { uint32_t len; T items[capacity]; }`.
    Array {
        /// The type of the items.
        item: Box<SchemaType>,
        /// The most items.
        capacity: u32,
        /// The offset of the first item.
        items_offset: usize,
        /// The layout of the whole array.
        layout: Layout,
    },
    /// Named fields, sorted by name.
    Struct {
        /// The fields in C order.
        fields: Vec<SchemaField>,
        /// The layout of the struct.
        layout: Layout,
    },
}

/// Where a schema path ends, see [`SchemaType::resolve`].
pub enum Resolved<'a> {
    /// At the part of type `ty`, `offset` bytes from the start, after `consumed` path parts (parts after an overlay are
    /// left to reflection).
    At {
        /// The type there.
        ty: &'a SchemaType,
        /// Its offset.
        offset: usize,
        /// The path parts used.
        consumed: usize,
    },
    /// One past the last item of an array (with room for one more): assigning there appends.
    End {
        /// The array.
        array: &'a SchemaType,
        /// Its offset.
        offset: usize,
    },
    /// Out of range: past an array's length, or a field which doesn't exist.
    Missing,
}

fn schema_error(message: String) -> InteropError {
    InteropError::string(message)
}

impl SchemaType {
    /// Parses a schema table: a scalar name or an overlay type path (`"f32"`, `"glam::Vec3"`), an array
    /// `{ item, capacity }`, or a struct `{ name = type, .. }`.
    pub fn parse(value: &ScriptValue, registry: &TypeRegistry) -> Result<Self, InteropError> {
        match value {
            ScriptValue::String(name) => {
                if let Some(scalar) = SchemaScalar::parse(name) {
                    return Ok(Self::Scalar(scalar));
                }
                let registration = registry
                    .get_with_type_path(name)
                    .or_else(|| registry.get_with_short_type_path(name))
                    .ok_or_else(|| {
                        schema_error(format!(
                            "schema type `{name}` is no scalar or registered type"
                        ))
                    })?;
                let overlay = *registration.data::<ReflectFfiField>().ok_or_else(|| {
                    schema_error(format!(
                        "schema type `{name}` has no overlay (`ReflectFfiField`)"
                    ))
                })?;
                let default = registration.data::<ReflectDefault>().ok_or_else(|| {
                    schema_error(format!("schema type `{name}` has no `ReflectDefault`"))
                })?;
                let value = default.default();
                if value.as_any().type_id() != registration.type_id() {
                    return Err(schema_error(format!(
                        "the default of `{name}` is not a `{name}`"
                    )));
                }
                // Safety: the box holds a value of the type, `overlay.size` bytes, which is `Copy`
                let default = unsafe {
                    std::slice::from_raw_parts(
                        &*value as *const dyn Reflect as *const u8,
                        overlay.size,
                    )
                }
                .into();
                Ok(Self::Overlay {
                    type_id: registration.type_id(),
                    overlay,
                    default,
                })
            }
            ScriptValue::List(parts) => {
                let (Some(item), Some(ScriptValue::Integer(capacity)), 2) =
                    (parts.front(), parts.get(1), parts.len())
                else {
                    return Err(schema_error(
                        "a schema array is `{ item type, capacity }`".to_owned(),
                    ));
                };
                let capacity = u32::try_from(*capacity)
                    .map_err(|_| schema_error(format!("bad schema array capacity {capacity}")))?;
                let item = Box::new(Self::parse(item, registry)?);
                let items = Layout::from_size_align(
                    item.layout().size() * capacity as usize,
                    item.layout().align(),
                )
                .map_err(InteropError::external)?;
                let (layout, items_offset) = Layout::new::<u32>()
                    .extend(items)
                    .map_err(InteropError::external)?;
                Ok(Self::Array {
                    item,
                    capacity,
                    items_offset,
                    layout: layout.pad_to_align(),
                })
            }
            ScriptValue::Map(entries) => {
                let mut names = entries.keys().collect::<Vec<_>>();
                names.sort();
                let mut layout = Layout::from_size_align(0, 1).map_err(InteropError::external)?;
                let mut fields = Vec::with_capacity(names.len());
                for name in names {
                    let ty = Self::parse(&entries[name], registry)?;
                    let (extended, offset) =
                        layout.extend(ty.layout()).map_err(InteropError::external)?;
                    layout = extended;
                    fields.push(SchemaField {
                        name: name.clone(),
                        ty,
                        offset,
                    });
                }
                Ok(Self::Struct {
                    fields,
                    layout: layout.pad_to_align(),
                })
            }
            _ => Err(schema_error(
                "a schema is a type name, `{ item type, capacity }` or `{ field = type, .. }`"
                    .to_owned(),
            )),
        }
    }

    /// The component of `data`: `struct { data; }`.
    pub fn component(data: Self) -> Self {
        let layout = data.layout();
        Self::Struct {
            fields: vec![SchemaField {
                name: "data".to_owned(),
                ty: data,
                offset: 0,
            }],
            layout,
        }
    }

    /// The size and alignment.
    pub fn layout(&self) -> Layout {
        match self {
            Self::Scalar(scalar) => scalar.layout(),
            Self::Overlay { overlay, .. } => Layout::from_size_align(overlay.size, overlay.align)
                .unwrap_or_else(|_| Layout::new::<()>()),
            Self::Array { layout, .. } | Self::Struct { layout, .. } => *layout,
        }
    }

    /// Whether references to this part are [`ScriptStruct`]s, not values of a Rust type.
    pub fn is_script_struct(&self) -> bool {
        matches!(self, Self::Array { .. } | Self::Struct { .. })
    }

    /// The number of items of the array at `bytes`.
    fn len(bytes: &[u8]) -> usize {
        u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize
    }

    /// Where `path` leads from a value of this type at `bytes` (its bytes, which only array lengths are read from).
    pub fn resolve<'a>(&'a self, bytes: &[u8], path: &[ReferencePart]) -> Resolved<'a> {
        let (mut ty, mut offset) = (self, 0);
        for (consumed, part) in path.iter().enumerate() {
            match (ty, part) {
                (Self::Struct { fields, .. }, ReferencePart::StringAccess(name)) => {
                    let Some(field) = fields.iter().find(|field| field.name == *name) else {
                        return Resolved::Missing;
                    };
                    (ty, offset) = (&field.ty, offset + field.offset);
                }
                (
                    Self::Array {
                        item,
                        capacity,
                        items_offset,
                        ..
                    },
                    ReferencePart::IntegerAccess(index),
                ) => {
                    let len = Self::len(&bytes[offset..]);
                    let Ok(index) = usize::try_from(*index) else {
                        return Resolved::Missing;
                    };
                    if index >= len {
                        let appends = index == len && len < *capacity as usize;
                        return match appends && consumed + 1 == path.len() {
                            true => Resolved::End { array: ty, offset },
                            false => Resolved::Missing,
                        };
                    }
                    offset += items_offset + index * item.layout().size();
                    ty = item;
                }
                (Self::Scalar(_) | Self::Overlay { .. }, _) => {
                    return Resolved::At {
                        ty,
                        offset,
                        consumed,
                    };
                }
                _ => return Resolved::Missing,
            }
        }
        Resolved::At {
            ty,
            offset,
            consumed: path.len(),
        }
    }

    /// A reference to the leaf at `ptr`: a scalar, or an overlay type through `ReflectFromPtr`. `None` for structs and
    /// arrays.
    ///
    /// # Safety
    /// `ptr` points to a value of this type, valid and not mutably aliased for `'a`.
    pub unsafe fn reflect_leaf<'a>(
        &self,
        ptr: *const u8,
        registry: &TypeRegistry,
    ) -> Option<&'a dyn PartialReflect> {
        match self {
            // Safety: promised by the caller
            Self::Scalar(scalar) => Some(unsafe { scalar.reflect(ptr) }),
            Self::Overlay { type_id, .. } => {
                let from_ptr = registry.get_type_data::<bevy_reflect::ReflectFromPtr>(*type_id)?;
                // Safety: promised by the caller, the value is of `type_id`
                unsafe {
                    let ptr = bevy_ecs::ptr::Ptr::new(NonNull::new(ptr.cast_mut())?);
                    Some(from_ptr.ptr_as_reflect(ptr).as_partial_reflect())
                }
            }
            _ => None,
        }
    }

    /// [`Self::reflect_leaf`] for writing.
    ///
    /// # Safety
    /// `ptr` points to a value of this type, valid and not aliased for `'a`.
    pub unsafe fn reflect_leaf_mut<'a>(
        &self,
        ptr: *mut u8,
        registry: &TypeRegistry,
    ) -> Option<&'a mut dyn PartialReflect> {
        match self {
            // Safety: promised by the caller
            Self::Scalar(scalar) => Some(unsafe { scalar.reflect_mut(ptr) }),
            Self::Overlay { type_id, .. } => {
                let from_ptr = registry.get_type_data::<bevy_reflect::ReflectFromPtr>(*type_id)?;
                // Safety: promised by the caller, the value is of `type_id`
                unsafe {
                    let ptr = bevy_ecs::ptr::PtrMut::new(NonNull::new(ptr)?);
                    Some(from_ptr.ptr_as_reflect_mut(ptr).as_partial_reflect_mut())
                }
            }
            _ => None,
        }
    }

    /// Writes the default value: zeros, overlays' defaults, empty arrays.
    pub fn write_default(&self, bytes: &mut [u8]) {
        match self {
            Self::Scalar(_) => bytes[..self.layout().size()].fill(0),
            Self::Overlay { default, .. } => bytes[..default.len()].copy_from_slice(default),
            Self::Array {
                item,
                capacity,
                items_offset,
                layout,
            } => {
                bytes[..layout.size()].fill(0);
                let size = item.layout().size();
                for index in 0..*capacity as usize {
                    item.write_default(&mut bytes[items_offset + index * size..]);
                }
            }
            Self::Struct { fields, layout } => {
                bytes[..layout.size()].fill(0);
                for field in fields {
                    field.ty.write_default(&mut bytes[field.offset..]);
                }
            }
        }
    }

    /// Reads the value at `bytes`: numbers and booleans, copies of overlay types, lists and maps.
    pub fn read(&self, bytes: &[u8]) -> ScriptValue {
        match self {
            Self::Scalar(scalar) => {
                let mut raw = [0u8; 8];
                let size = scalar.layout().size();
                raw[..size].copy_from_slice(&bytes[..size]);
                match scalar {
                    SchemaScalar::F32 => {
                        ScriptValue::Float(
                            f32::from_ne_bytes([raw[0], raw[1], raw[2], raw[3]]) as f64
                        )
                    }
                    SchemaScalar::F64 => ScriptValue::Float(f64::from_ne_bytes(raw)),
                    SchemaScalar::I32 => {
                        ScriptValue::Integer(
                            i32::from_ne_bytes([raw[0], raw[1], raw[2], raw[3]]) as i64
                        )
                    }
                    SchemaScalar::I64 => ScriptValue::Integer(i64::from_ne_bytes(raw)),
                    SchemaScalar::U32 => {
                        ScriptValue::Integer(
                            u32::from_ne_bytes([raw[0], raw[1], raw[2], raw[3]]) as i64
                        )
                    }
                    SchemaScalar::Bool => ScriptValue::Bool(raw[0] != 0),
                }
            }
            Self::Overlay { overlay, .. } => ScriptValue::Reference(
                // Safety: the bytes are a value of the overlay's type
                ReflectReference::new_allocated_boxed(unsafe {
                    (overlay.read_value)(bytes.as_ptr())
                }),
            ),
            Self::Array {
                item, items_offset, ..
            } => {
                let size = item.layout().size();
                ScriptValue::List(
                    (0..Self::len(bytes))
                        .map(|index| item.read(&bytes[items_offset + index * size..]))
                        .collect(),
                )
            }
            Self::Struct { fields, .. } => ScriptValue::Map(
                fields
                    .iter()
                    .map(|field| (field.name.clone(), field.ty.read(&bytes[field.offset..])))
                    .collect(),
            ),
        }
    }

    /// Writes `value` to `bytes`: numbers and booleans to scalars, values of the type to overlays, lists to arrays (at most
    /// their capacity), maps to structs (missing fields get their default, unknown ones are an error). A reference to a
    /// struct or array of a schema'd component is read first.
    pub fn write(
        &self,
        bytes: &mut [u8],
        value: ScriptValue,
        world: &WorldGuard,
    ) -> Result<(), InteropError> {
        let value = match value {
            ScriptValue::Reference(reference) if self.is_script_struct() => {
                reference.read_script_struct(world.clone())?
            }
            value => value,
        };
        match (self, value) {
            (Self::Scalar(scalar), value) => {
                // numbers convert like `as` casts, as they do into Rust numbers
                let (integer, float) = match value {
                    ScriptValue::Integer(i) => (i, i as f64),
                    ScriptValue::Float(f) => (f as i64, f),
                    ScriptValue::Bool(b) if *scalar == SchemaScalar::Bool => {
                        (b as i64, b as u8 as f64)
                    }
                    value => {
                        return Err(InteropError::value_mismatch(TypeId::of::<f64>(), value));
                    }
                };
                match scalar {
                    SchemaScalar::F32 => bytes[..4].copy_from_slice(&(float as f32).to_ne_bytes()),
                    SchemaScalar::F64 => bytes[..8].copy_from_slice(&float.to_ne_bytes()),
                    SchemaScalar::I32 => {
                        bytes[..4].copy_from_slice(&(integer as i32).to_ne_bytes())
                    }
                    SchemaScalar::I64 => bytes[..8].copy_from_slice(&integer.to_ne_bytes()),
                    SchemaScalar::U32 => {
                        bytes[..4].copy_from_slice(&(integer as u32).to_ne_bytes())
                    }
                    SchemaScalar::Bool => bytes[0] = (integer != 0) as u8,
                }
                Ok(())
            }
            (
                Self::Overlay {
                    type_id, overlay, ..
                },
                ScriptValue::Reference(reference),
            ) => {
                reference.with_reflect(world.clone(), |value| {
                    let concrete = value.try_as_reflect().map(|value| value.as_any().type_id());
                    if concrete != Some(*type_id) {
                        return Err(InteropError::type_mismatch(*type_id, concrete));
                    }
                    // Safety: the value is a `type_id`, `overlay.size` bytes, which is `Copy`
                    let source = unsafe {
                        std::slice::from_raw_parts(
                            value as *const dyn PartialReflect as *const u8,
                            overlay.size,
                        )
                    };
                    bytes[..overlay.size].copy_from_slice(source);
                    Ok(())
                })?
            }
            (
                Self::Array {
                    item,
                    capacity,
                    items_offset,
                    ..
                },
                ScriptValue::List(items),
            ) => {
                if items.len() > *capacity as usize {
                    return Err(schema_error(format!(
                        "{} items don't fit an array of {capacity}",
                        items.len()
                    )));
                }
                self.write_default(bytes);
                bytes[..4].copy_from_slice(&(items.len() as u32).to_ne_bytes());
                let size = item.layout().size();
                for (index, value) in items.into_iter().enumerate() {
                    item.write(&mut bytes[items_offset + index * size..], value, world)?;
                }
                Ok(())
            }
            // an empty Lua table is an empty map or list
            (Self::Array { .. }, ScriptValue::Map(entries)) if entries.is_empty() => {
                self.write(bytes, ScriptValue::List(Default::default()), world)
            }
            (Self::Struct { .. }, ScriptValue::List(items)) if items.is_empty() => {
                self.write(bytes, ScriptValue::Map(Default::default()), world)
            }
            (Self::Struct { fields, .. }, ScriptValue::Map(entries)) => {
                self.write_default(bytes);
                for (name, value) in entries {
                    let field = fields
                        .iter()
                        .find(|field| field.name == name)
                        .ok_or_else(|| schema_error(format!("the schema has no field `{name}`")))?;
                    field.ty.write(&mut bytes[field.offset..], value, world)?;
                }
                Ok(())
            }
            (_, value) => Err(InteropError::value_mismatch(
                TypeId::of::<ScriptStruct>(),
                value,
            )),
        }
    }

    /// Appends `value` to the array at `bytes`, which has room for it (see [`Resolved::End`]).
    pub fn push(
        &self,
        bytes: &mut [u8],
        value: ScriptValue,
        world: &WorldGuard,
    ) -> Result<(), InteropError> {
        let Self::Array {
            item, items_offset, ..
        } = self
        else {
            return Err(InteropError::str("not a schema array"));
        };
        let len = Self::len(bytes);
        item.write(
            &mut bytes[items_offset + len * item.layout().size()..],
            value,
            world,
        )?;
        bytes[..4].copy_from_slice(&(len as u32 + 1).to_ne_bytes());
        Ok(())
    }

    /// The number of items of the array at `bytes`, `None` if this isn't an array.
    pub fn array_len(&self, bytes: &[u8]) -> Option<usize> {
        matches!(self, Self::Array { .. }).then(|| Self::len(bytes))
    }
}

/// A new value of a schema'd component, aligned, inserted with [`SchemaBytes::insert_into`].
pub struct SchemaBytes {
    ptr: NonNull<u8>,
    layout: Layout,
}

impl SchemaBytes {
    /// The default value of `schema`'s component.
    pub fn new(schema: &Schema) -> Self {
        let layout = schema.component.layout();
        let ptr = match layout.size() {
            // a dangling pointer at the alignment, for zero sized components
            0 => NonNull::new(std::ptr::without_provenance_mut(layout.align()))
                .unwrap_or(NonNull::dangling()),
            // Safety: the layout isn't zero sized
            _ => NonNull::new(unsafe { std::alloc::alloc(layout) })
                .unwrap_or_else(|| std::alloc::handle_alloc_error(layout)),
        };
        let mut bytes = Self { ptr, layout };
        bytes.bytes_mut().copy_from_slice(&schema.default);
        bytes
    }

    /// The bytes.
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        // Safety: the allocation is `layout.size()` bytes, initialized by `new`
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.layout.size()) }
    }

    /// Inserts the value as the component `component_id` of `entity`, which has the layout of this value's schema.
    pub fn insert_into(
        self,
        world: WorldGuard,
        entity: bevy_ecs::entity::Entity,
        component_id: bevy_ecs::component::ComponentId,
    ) -> Result<(), InteropError> {
        world.with_world_mut(|world| {
            let mut entity_mut = world
                .get_entity_mut(entity)
                .map_err(|_| InteropError::missing_entity(entity))?;
            // Safety: the bytes are a value of the component's layout (registered for its schema), the world copies
            // them, schema'd components own nothing to drop
            unsafe {
                entity_mut.insert_by_id(component_id, bevy_ecs::ptr::OwningPtr::new(self.ptr))
            };
            Ok(())
        })?
    }
}

impl Drop for SchemaBytes {
    fn drop(&mut self) {
        if self.layout.size() != 0 {
            // Safety: allocated by `new` with this layout
            unsafe { std::alloc::dealloc(self.ptr.as_ptr(), self.layout) };
        }
    }
}

/// A schema'd script component: its type (`struct { data; }`) and its C name, for LuaJIT views.
#[derive(Debug)]
pub struct Schema {
    /// The component, `struct { data; }`.
    pub component: SchemaType,
    /// The bytes of a new component, see [`SchemaType::write_default`].
    pub default: Box<[u8]>,
    /// The C name of the component's struct (made once per registered component, so kept for good).
    pub c_name: &'static str,
}

impl Schema {
    /// The schema of a component whose data is `data`, named `c_name` in C.
    pub fn new(data: SchemaType, c_name: String) -> Arc<Self> {
        let component = SchemaType::component(data);
        let mut default = vec![0; component.layout().size()].into_boxed_slice();
        component.write_default(&mut default);
        Arc::new(Self {
            component,
            default,
            c_name: Box::leak(c_name.into_boxed_str()),
        })
    }
}
