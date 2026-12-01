//! Schemas of script components: data stored inline as a C struct, see `register_new_component`.
//!
//! ```text
//! register_new_component("script.game", "Bouncy", nil, { restitution = "f64", left = "i32" })
//!   -> the component is `struct { struct { int32_t left; double restitution; } data; }`, fields sorted by name
//! ```
//!
//! References resolve schema paths to typed leaves ([`SchemaType::resolve`], see `reference`): `bouncy.data.left` is a
//! `&i32` into the component, overlay fields are their Rust type (i.e. `glam::Vec3`). Structs and arrays have no Rust
//! type: they are [`ScriptStruct`] references, read and written whole as [`ScriptValue`]s (see `value`). On LuaJIT
//! they are views.

mod bytes;
mod reference;
mod value;

pub use bytes::SchemaBytes;

use std::{alloc::Layout, any::TypeId, sync::Arc};

use bevy_mod_scripting_ffi::{FfiField, ReflectFfiField};
use bevy_reflect::{Reflect, TypeRegistry, std_traits::ReflectDefault};

use crate::{InteropError, ReferencePart, ScriptValue};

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

/// The first `N` bytes.
fn head<const N: usize>(bytes: &[u8]) -> [u8; N] {
    let mut head = [0; N];
    head.copy_from_slice(&bytes[..N]);
    head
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
                        InteropError::string(format!(
                            "schema type `{name}` is no scalar or registered type"
                        ))
                    })?;
                let overlay = *registration.data::<ReflectFfiField>().ok_or_else(|| {
                    InteropError::string(format!(
                        "schema type `{name}` has no overlay (`ReflectFfiField`)"
                    ))
                })?;
                let default = registration.data::<ReflectDefault>().ok_or_else(|| {
                    InteropError::string(format!("schema type `{name}` has no `ReflectDefault`"))
                })?;
                let value = default.default();
                if value.as_any().type_id() != registration.type_id() {
                    return Err(InteropError::string(format!(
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
                    return Err(InteropError::str(
                        "a schema array is `{ item type, capacity }`",
                    ));
                };
                let capacity = u32::try_from(*capacity).map_err(|_| {
                    InteropError::string(format!("bad schema array capacity {capacity}"))
                })?;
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
                let mut layout = Layout::new::<()>();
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
            _ => Err(InteropError::str(
                "a schema is a type name, `{ item type, capacity }` or `{ field = type, .. }`",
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
        u32::from_ne_bytes(head(bytes)) as usize
    }

    /// The number of items of the array at `bytes`, `None` if this isn't an array.
    pub fn array_len(&self, bytes: &[u8]) -> Option<usize> {
        matches!(self, Self::Array { .. }).then(|| Self::len(bytes))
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
