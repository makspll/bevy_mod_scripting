//! Schema'd values as [`ScriptValue`]s: read whole, written whole (missing fields default, unknown ones are errors).

use std::any::TypeId;

use bevy_reflect::PartialReflect;

use super::{SchemaScalar, SchemaType, ScriptStruct, head};
use crate::{InteropError, ReflectReference, ScriptValue, WorldGuard};

impl SchemaType {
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
            Self::Scalar(scalar) => match scalar {
                SchemaScalar::F32 => ScriptValue::Float(f32::from_ne_bytes(head(bytes)) as f64),
                SchemaScalar::F64 => ScriptValue::Float(f64::from_ne_bytes(head(bytes))),
                SchemaScalar::I32 => ScriptValue::Integer(i32::from_ne_bytes(head(bytes)) as i64),
                SchemaScalar::I64 => ScriptValue::Integer(i64::from_ne_bytes(head(bytes))),
                SchemaScalar::U32 => ScriptValue::Integer(u32::from_ne_bytes(head(bytes)) as i64),
                SchemaScalar::Bool => ScriptValue::Bool(bytes[0] != 0),
            },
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
                    return Err(InteropError::string(format!(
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
                    let field =
                        fields
                            .iter()
                            .find(|field| field.name == name)
                            .ok_or_else(|| {
                                InteropError::string(format!("the schema has no field `{name}`"))
                            })?;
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

    /// Appends `value` to the array at `bytes`, which has room for it (see [`super::Resolved::End`]).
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
}
