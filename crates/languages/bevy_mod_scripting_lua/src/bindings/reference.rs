//! The userdata of values scripts hold: references to values in the world, types, and variants of enums. Indexing
//! them goes through the schema, the same in every language (see [`bevy_mod_scripting_bindings::index`] and
//! [`mod@bevy_mod_scripting_bindings::lookup`]).

use bevy_mod_scripting_asset::Language;
use bevy_mod_scripting_bindings::{
    Arg, Callable, EnumVariantRef, Frame, Indexed, InteropError, LookupOn, ReflectReference,
    ScriptMember, ScriptSchema, TypeIndex, WorldExtensions, index, lookup,
};
use bevy_mod_scripting_bindings_domain::ScriptOperatorNames;
use bevy_mod_scripting_world::ThreadWorldContainer;
use mlua::{Lua, MetaMethod, UserData, UserDataFields, UserDataMethods, UserDataRef, Value};
use std::sync::Arc;

use crate::{IntoInteropError, IntoMluaError};

use super::script_value::{LuaSink, member_function, with_value};

/// Runs `f` with a frame of the world of the running script, and the schema it was frozen with: no world outside of a
/// script's callback, no schema before the freeze (the functions needing them fail).
///
/// Inside [`in_callback`] that's the frame it built, otherwise one built now.
pub(crate) fn with_frame<O>(
    f: impl FnOnce(&Frame<'_>, Option<&ScriptSchema>) -> Result<O, InteropError>,
) -> Result<O, InteropError> {
    let current = CURRENT_FRAME.get();
    if current.is_null() {
        return build_frame(f);
    }
    // SAFETY: set by `in_callback` to a `CallbackFrame` on its stack, which outlives the callback, and reset before
    // `in_callback` returns or unwinds
    let current = unsafe { &*current.cast::<CallbackFrame<'_>>() };
    f(current.frame, current.script_schema)
}

thread_local! {
    /// The [`CallbackFrame`] of the innermost [`in_callback`] running on this thread, or null.
    static CURRENT_FRAME: std::cell::Cell<*const ()> = const { std::cell::Cell::new(std::ptr::null()) };
}

/// What [`with_frame`] hands out inside [`in_callback`].
struct CallbackFrame<'a> {
    frame: &'a Frame<'a>,
    script_schema: Option<&'a ScriptSchema>,
}

/// Resets [`CURRENT_FRAME`] to the outer callback's on drop, unwinding included.
struct RestoreFrame(*const ());

impl Drop for RestoreFrame {
    fn drop(&mut self) {
        CURRENT_FRAME.set(self.0);
    }
}

/// Runs `f`, a call into Lua (a callback, a script's body), with a frame built once for every BMS function Lua calls
/// meanwhile, instead of one per call. The world and schema can't change during the callback: they're the thread's.
///
/// Callbacks and script loads run in one already; use it when calling Lua functions from Rust directly.
pub fn in_callback<O>(f: impl FnOnce() -> Result<O, InteropError>) -> Result<O, InteropError> {
    build_frame(|frame, script_schema| {
        let current = CallbackFrame {
            frame,
            script_schema,
        };
        let _restore = RestoreFrame(CURRENT_FRAME.replace((&raw const current).cast()));
        f()
    })
}

/// Builds the frame [`with_frame`] gives, from the thread's world.
fn build_frame<O>(
    f: impl FnOnce(&Frame<'_>, Option<&ScriptSchema>) -> Result<O, InteropError>,
) -> Result<O, InteropError> {
    let Ok(context) = ThreadWorldContainer::try_get_context() else {
        return f(&Frame::default().with_language(Language::Lua), None);
    };
    let world = context.world;
    match world.script_schema() {
        Ok(script_schema) => {
            let frame = script_schema.frame(world.clone(), Language::Lua)?;
            f(&frame, Some(&script_schema))
        }
        // SAFETY: no schema
        Err(_) => f(
            &unsafe { Frame::new(Some(world.clone()), None) }.with_language(Language::Lua),
            None,
        ),
    }
}

/// The schema, or an error saying it isn't frozen yet.
pub(crate) fn schema_of(
    script_schema: Option<&ScriptSchema>,
) -> Result<&ScriptSchema, InteropError> {
    script_schema.ok_or(InteropError::str("the script functions aren't frozen yet"))
}

/// The function `name` of values of `type_index` (operators, `iter`, `display`): its own, else its groups'.
pub(crate) fn value_function(
    script_schema: &ScriptSchema,
    type_index: TypeIndex,
    name: &'static str,
) -> Result<Arc<dyn Callable>, InteropError> {
    let function = script_schema
        .symbol(name)
        .and_then(|symbol| lookup(script_schema, LookupOn::Value(type_index), symbol));
    match function {
        Some(ScriptMember::Function(function)) => script_schema
            .functions
            .get(function)
            .map(|function| function.callable.clone())
            .ok_or(InteropError::str("a function of the schema is missing")),
        _ => Err(InteropError::string(format!(
            "values of this type have no function `{name}`"
        ))),
    }
}

/// Calls the function `name` of `reference`'s type with it, see [`value_function`].
fn call_value_function(
    lua: &Lua,
    reference: &ReflectReference,
    name: &'static str,
) -> mlua::Result<Value> {
    with_frame(|frame, script_schema| {
        let function = value_function(
            schema_of(script_schema)?,
            reference.place().end_type(),
            name,
        )?;
        let mut sink = LuaSink::new(lua);
        function.call(frame, &&[Arg::reference(reference)][..], &mut sink)?;
        sink.into_value()
    })
    .map_err(IntoMluaError::to_lua_error)
}

/// Lua UserData wrapper for [`ReflectReference`]: a value in the world (a component, resource, asset, or one allocated for
/// scripts) and the path from there to the value.
#[derive(Clone)]
pub struct LuaReflectReference(pub ReflectReference);

impl AsRef<ReflectReference> for LuaReflectReference {
    fn as_ref(&self) -> &ReflectReference {
        &self.0
    }
}

impl From<LuaReflectReference> for ReflectReference {
    fn from(value: LuaReflectReference) -> Self {
        value.0
    }
}

impl From<ReflectReference> for LuaReflectReference {
    fn from(value: ReflectReference) -> Self {
        Self(value)
    }
}

impl UserData for LuaReflectReference {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        // operators call the operator's function with the operands as they are on the stack, see
        // `super::native::reference_operator`. Lua calls them with the operands in their original order, so for `2 * v`
        // the value is on the right; `#v` goes through `len` which types can override
        for (metamethod, operator) in [
            (MetaMethod::Add, ScriptOperatorNames::Addition),
            (MetaMethod::Sub, ScriptOperatorNames::Subtraction),
            (MetaMethod::Mul, ScriptOperatorNames::Multiplication),
            (MetaMethod::Div, ScriptOperatorNames::Division),
            (MetaMethod::Mod, ScriptOperatorNames::Remainder),
            (MetaMethod::Pow, ScriptOperatorNames::Exponentiation),
            (MetaMethod::Unm, ScriptOperatorNames::Negation),
            (MetaMethod::Len, ScriptOperatorNames::Length),
        ] {
            let function = super::native::reference_operator_function(operator);
            // Safety: the function follows the Lua C API, see `reference_operator`
            f.add_meta_field_with(metamethod, move |lua| unsafe {
                lua.create_c_function(function)
            });
        }
        // comparisons are functions shared by every reference, see `push_comparison`
        for (metamethod, op) in [
            (MetaMethod::Eq, super::native::EQ),
            (MetaMethod::Lt, super::native::LT),
            (MetaMethod::Le, super::native::LE),
        ] {
            // Safety: pushes the function, raising only in the protected mode `exec_raw` runs it in
            f.add_meta_field_with(metamethod, move |lua| unsafe {
                lua.exec_raw::<mlua::Function>((), |state| {
                    super::native::push_comparison(state, op)
                })
            });
        }
    }

    fn add_methods<T: UserDataMethods<Self>>(m: &mut T) {
        // methods come back unbound, `v:method()` passes the value itself
        m.add_meta_function(
            MetaMethod::Index,
            |lua, (this, key): (UserDataRef<LuaReflectReference>, Value)| {
                profiling::function_scope!("MetaMethod::Index");
                with_frame(|frame, script_schema| {
                    let indexed = with_indexed(frame, &this.0, &key)?;
                    match indexed {
                        Indexed::Function(function) => member_function(
                            lua,
                            &schema_of(script_schema)?.functions,
                            function,
                            None,
                        ),
                        Indexed::Value(reached) => {
                            let mut sink = LuaSink::new(lua);
                            frame.reprs()?.get(frame, &reached, &mut sink)?;
                            sink.into_value()
                        }
                    }
                })
                .map_err(IntoMluaError::to_lua_error)
            },
        );

        m.add_meta_function(
            MetaMethod::NewIndex,
            |_, (this, key, value): (UserDataRef<LuaReflectReference>, Value, Value)| {
                profiling::function_scope!("MetaMethod::NewIndex");
                with_frame(|frame, _| {
                    let Indexed::Value(reached) = with_indexed(frame, &this.0, &key)? else {
                        return Err(InteropError::str("a method can't be assigned to"));
                    };
                    let reprs = frame.reprs()?;
                    with_value(&value, &mut |value| reprs.set(frame, &reached, value))
                })
                .map_err(IntoMluaError::to_lua_error)
            },
        );

        #[cfg(any(
            feature = "lua54",
            feature = "lua53",
            feature = "lua52",
            feature = "luajit52",
        ))]
        m.add_meta_function(
            MetaMethod::Pairs,
            |lua, this: UserDataRef<LuaReflectReference>| {
                profiling::function_scope!("MetaMethod::Pairs");
                call_value_function(lua, &this.0, "iter")
            },
        );

        m.add_meta_function(
            MetaMethod::ToString,
            |lua, this: UserDataRef<LuaReflectReference>| {
                profiling::function_scope!("MetaMethod::ToString");
                call_value_function(lua, &this.0, "display")
            },
        );
    }
}

/// Indexes `reference` with the Lua value `key`, see [`index`].
fn with_indexed(
    frame: &Frame<'_>,
    reference: &ReflectReference,
    key: &Value,
) -> Result<Indexed, InteropError> {
    let mut indexed = None;
    with_value(key, &mut |key| {
        indexed = Some(index(frame, reference, key)?);
        Ok(())
    })?;
    indexed.ok_or(InteropError::str("the key wasn't read"))
}

/// What a name is on a type or variant, as a Lua value.
fn static_member(lua: &Lua, on: LookupOn, key: &Value) -> mlua::Result<Value> {
    with_frame(|_, script_schema| {
        let script_schema = schema_of(script_schema)?;
        let member = match key {
            Value::String(name) => script_schema
                .symbol(&name.to_str().map_err(IntoInteropError::to_bms_error)?)
                .and_then(|symbol| lookup(script_schema, on, symbol)),
            _ => None,
        };
        match member {
            Some(ScriptMember::Function(function)) => {
                member_function(lua, &script_schema.functions, function, None)
            }
            Some(ScriptMember::Shared { function, bound }) => {
                member_function(lua, &script_schema.functions, function, Some(bound))
            }
            Some(ScriptMember::Variant(variant)) => lua
                .create_userdata(LuaVariant(variant))
                .map(Value::UserData)
                .map_err(IntoInteropError::to_bms_error),
            None => Err(InteropError::string(format!(
                "no member {:?}",
                key.to_string().unwrap_or_default()
            ))),
        }
    })
    .map_err(IntoMluaError::to_lua_error)
}

/// A type itself, i.e. what [`bevy_mod_scripting_bindings::ScriptValue::Type`] is in Lua. Indexing it reaches the
/// type's static members, i.e. `Entity.from_raw(..)`, `Option.None`, `Vec3.new{..}`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LuaTypeRef(pub TypeIndex);

impl UserData for LuaTypeRef {
    fn add_methods<T: UserDataMethods<Self>>(m: &mut T) {
        m.add_meta_function(
            MetaMethod::Index,
            |lua, (this, key): (UserDataRef<LuaTypeRef>, Value)| {
                profiling::function_scope!("MetaMethod::Index");
                static_member(lua, LookupOn::Type(this.0), &key)
            },
        );
        m.add_meta_function(MetaMethod::Eq, |_, (this, other): (Value, Value)| {
            Ok(type_of(&this).is_some() && type_of(&this) == type_of(&other))
        });
    }
}

fn type_of(value: &Value) -> Option<TypeIndex> {
    value
        .as_userdata()?
        .borrow::<LuaTypeRef>()
        .ok()
        .map(|type_ref| type_ref.0)
}

/// A variant of an enum, i.e. what [`bevy_mod_scripting_bindings::ScriptValue::Variant`] is in Lua: `Option.None`,
/// `Shape.Rect`. Indexing it reaches its enum's variant functions, i.e. `Shape.Rect.new{..}`; `==` compares it with
/// variants and values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LuaVariant(pub EnumVariantRef);

impl UserData for LuaVariant {
    fn add_methods<T: UserDataMethods<Self>>(m: &mut T) {
        m.add_meta_function(
            MetaMethod::Index,
            |lua, (this, key): (UserDataRef<LuaVariant>, Value)| {
                profiling::function_scope!("MetaMethod::Index");
                static_member(lua, LookupOn::Variant(this.0), &key)
            },
        );
        // the variant group's `eq`, with the variant first: Lua calls this for `v == Shape.Rect` too when `v` is a
        // reference whose own `__eq` isn't this one
        m.add_meta_function(MetaMethod::Eq, |_, (this, other): (Value, Value)| {
            let (variant, other) = match (variant_of(&this), variant_of(&other)) {
                (Some(variant), _) => (variant, other),
                (None, Some(variant)) => (variant, this),
                (None, None) => return Ok(false),
            };
            with_frame(|frame, script_schema| {
                let script_schema = schema_of(script_schema)?;
                let eq = script_schema
                    .symbol("eq")
                    .and_then(|symbol| lookup(script_schema, LookupOn::Variant(variant), symbol));
                let Some(ScriptMember::Shared { function, bound }) = eq else {
                    return Err(InteropError::str("variants have no function `eq`"));
                };
                let function = script_schema
                    .functions
                    .get(function)
                    .ok_or(InteropError::str("a function of the schema is missing"))?;
                let mut equal = bevy_mod_scripting_bindings::ScriptValue::Unit;
                with_value(&other, &mut |other| {
                    bevy_mod_scripting_bindings::call_bound(
                        &*function.callable,
                        frame,
                        bound,
                        &&[other][..],
                        &mut equal,
                    )
                })?;
                Ok(matches!(
                    equal,
                    bevy_mod_scripting_bindings::ScriptValue::Bool(true)
                ))
            })
            .map_err(IntoMluaError::to_lua_error)
        });
    }
}

fn variant_of(value: &Value) -> Option<EnumVariantRef> {
    value
        .as_userdata()?
        .borrow::<LuaVariant>()
        .ok()
        .map(|variant| variant.0)
}
