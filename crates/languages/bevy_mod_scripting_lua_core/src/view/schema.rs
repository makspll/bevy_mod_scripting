//! Views of schema'd script components (see [`bevy_mod_scripting_bindings::schema`]): their C structs, generated from
//! the schema, and their descriptions for view.lua (arrays are list views).

use bevy_mod_scripting_bindings::schema::{Schema, SchemaType};
use bevy_mod_scripting_ffi::{CDecl, declarations};
use mlua::{Function, Lua, Table};

use super::describe_field;

/// Declares a schema'd component's C structs and builds its views, see `define` in view.lua.
pub(super) fn define_schema(lua: &Lua, define: &Function, schema: &Schema) -> mlua::Result<()> {
    let mut overlays = Vec::new();
    let mut structs = Vec::new();
    let description = describe_schema(
        lua,
        &schema.component,
        schema.c_name,
        &mut overlays,
        &mut structs,
    )?;
    description.set("size", schema.component.layout().size())?;
    let mut decl_list = declarations(&overlays)
        .map_err(mlua::Error::external)?
        .iter()
        .map(|decl| [decl.name.to_owned(), decl.cdef.to_owned()])
        .collect::<Vec<_>>();
    decl_list.extend(structs);
    define.call((lua.create_sequence_from(decl_list)?, description))
}

/// The description of the schema struct `ty` named `name` for `view.lua` (as `describe`'s), its C declaration pushed
/// to `structs` after those of its fields, the overlays its fields use to `overlays`.
fn describe_schema(
    lua: &Lua,
    ty: &SchemaType,
    name: &str,
    overlays: &mut Vec<CDecl>,
    structs: &mut Vec<[String; 2]>,
) -> mlua::Result<Table> {
    let SchemaType::Struct { fields, .. } = ty else {
        return Err(mlua::Error::external("only structs are described"));
    };
    let described = lua.create_table()?;
    let mut members = String::new();
    for field in fields {
        let (description, c_type) =
            describe_schema_field(lua, &field.ty, &field.name, name, overlays, structs)?;
        described.push(description)?;
        members.push_str(&format!("{c_type} {}; ", field.name));
    }
    structs.push([
        name.to_owned(),
        format!("typedef struct {{ {members}}} {name};"),
    ]);
    let description = lua.create_table()?;
    description.set("name", name)?;
    description.set("fields", described)?;
    Ok(description)
}

/// The description of a field of type `ty` named `field` of the schema struct `parent`, and its C type.
fn describe_schema_field(
    lua: &Lua,
    ty: &SchemaType,
    field: &str,
    parent: &str,
    overlays: &mut Vec<CDecl>,
    structs: &mut Vec<[String; 2]>,
) -> mlua::Result<(Table, String)> {
    // `{ name, kind, read_only }`, schema fields are never read only
    let described = |kind: &str| -> mlua::Result<Table> {
        let description = lua.create_table()?;
        description.set("name", field)?;
        description.set("kind", kind)?;
        description.set("read_only", false)?;
        Ok(description)
    };
    let nested = format!("{parent}_{field}");
    Ok(match ty {
        SchemaType::Scalar(scalar) => (described("scalar")?, scalar.c_name().to_owned()),
        SchemaType::Overlay { overlay, .. } => {
            let info = (overlay.info)();
            overlays.push(info.c_decl);
            (
                describe_field(lua, field, info, false)?,
                info.c_decl.name.to_owned(),
            )
        }
        SchemaType::Struct { .. } => {
            let description = described("struct")?;
            description.set(
                "type",
                describe_schema(lua, ty, &nested, overlays, structs)?,
            )?;
            (description, nested)
        }
        SchemaType::Array { item, capacity, .. } => {
            let (item_description, item_c_type) =
                describe_schema_field(lua, item, "items", &nested, overlays, structs)?;
            structs.push([
                nested.clone(),
                format!(
                    "typedef struct {{ uint32_t len; {item_c_type} items[{capacity}]; }} {nested};"
                ),
            ]);
            let array = lua.create_table()?;
            array.set("name", nested.as_str())?;
            array.set("capacity", *capacity)?;
            array.set("item", item_description)?;
            let description = described("array")?;
            description.set("type", array)?;
            (description, nested)
        }
    })
}
