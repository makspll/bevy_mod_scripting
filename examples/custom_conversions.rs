// The standard way of interacting with reflect types is via R<T> V<T> and M<T> wrappers.
// These do the following under the hood:
// - Claim the necessary access from underlying references
// - read in place, or copy the reflect value out, as needed
// You may want your types to convert from more than just references, i.e. primitives or perhaps from a variety other types.

// you can do this by implementing FromArg and IntoSink as needed

use bevy::{prelude::*, reflect::Typed};
use bevy_mod_scripting::prelude::*;
use bevy_mod_scripting_bindings::{
    AppReprRegistry, Arg, Frame, FromArg, InteropError, IntoSink, ReflectReference, Schema,
    ScriptSchema, ScriptType, ScriptTypeDescriptor, Sink, V,
};

// `ScriptType` forwards both conversions to `V<Self>`, `from = custom` leaves `FromArg` to us
#[derive(Clone, ScriptType, Reflect)]
#[script_type(from = custom)]
pub enum MyFunkyArgumentType {
    Nil,
    Number(usize),
    HandleToSprite(Handle<Image>),
}

impl FromArg for MyFunkyArgumentType {
    // what the conversion looks up in the schema once, when functions are registered: here what a reference needs
    type Resolved = <V<Self> as FromArg>::Resolved;

    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, InteropError> {
        // SAFETY: the caller's guarantee
        unsafe { <V<Self> as FromArg>::resolve(schema) }
    }

    unsafe fn from_arg(
        arg: Arg<'_>,
        resolved: Self::Resolved,
        frame: &Frame<'_>,
    ) -> Result<Self, InteropError> {
        match arg {
            Arg::Unit => Ok(Self::Nil),
            Arg::Integer(i) => Ok(Self::Number(i as usize)),
            Arg::Float(f) => Ok(Self::Number(f as usize)),
            // references point into the world, or to values allocated for scripts: copy it out like `V<Self>`
            // SAFETY: the caller's guarantee
            arg => {
                unsafe { <V<Self> as FromArg>::from_arg(arg, resolved, frame) }.map(V::into_inner)
            }
        }
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Union(vec![
            ScriptTypeDescriptor::Unit,
            <usize as FromArg>::script_type(),
            ScriptTypeDescriptor::Val(Self::type_info()),
        ])
    }
}

// you can do the same thing for IntoSink

// `into = custom` leaves `IntoSink` to us
#[derive(Clone, ScriptType, Reflect)]
#[script_type(into = custom)]
pub enum MyFunkyReturnType {
    Nil,
    Number(usize),
    HandleToSprite(Handle<Image>),
}

impl IntoSink for MyFunkyReturnType {
    type Resolved = <V<Handle<Image>> as IntoSink>::Resolved;

    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, InteropError> {
        // SAFETY: the caller's guarantee
        unsafe { <V<Handle<Image>> as IntoSink>::resolve(schema) }
    }

    unsafe fn into_sink(
        self,
        resolved: Self::Resolved,
        sink: &mut dyn Sink,
        frame: &Frame<'_>,
    ) -> Result<(), InteropError> {
        match self {
            // note if we return primitives, the type is no longer callable!
            // i.e. these get converted to primitive lua types
            MyFunkyReturnType::Nil => sink.unit(),
            MyFunkyReturnType::Number(n) => sink.integer(n as i64),
            // references stay callable though, in this case we change the type: the handle is allocated, and
            // scripts get a reference to it
            // SAFETY: the caller's guarantee
            MyFunkyReturnType::HandleToSprite(handle) => {
                return unsafe { V(handle).into_sink(resolved, sink, frame) };
            }
        }
        Ok(())
    }

    fn script_type() -> ScriptTypeDescriptor {
        ScriptTypeDescriptor::Union(vec![
            ScriptTypeDescriptor::Unit,
            <usize as IntoSink>::script_type(),
            <V<Handle<Image>> as IntoSink>::script_type(),
        ])
    }
}

// conversions are used for arguments and return values, fields are references by default. Implement both conversions and
// register the type with `register_value` (see `main`) for scripts to read and write fields of it through them too

#[derive(Clone, Reflect)]
pub struct Meters(f32);

impl FromArg for Meters {
    // value types can't look anything up in the schema
    type Resolved = ();

    unsafe fn resolve(_: &Schema) -> Result<(), InteropError> {
        Ok(())
    }

    unsafe fn from_arg(arg: Arg<'_>, _: (), frame: &Frame<'_>) -> Result<Self, InteropError> {
        // SAFETY: the caller's guarantee
        unsafe { f32::from_arg(arg, (), frame) }.map(Self)
    }

    fn script_type() -> ScriptTypeDescriptor {
        <f32 as FromArg>::script_type()
    }
}

impl IntoSink for Meters {
    type Resolved = ();

    unsafe fn resolve(_: &Schema) -> Result<(), InteropError> {
        Ok(())
    }

    unsafe fn into_sink(
        self,
        _: (),
        sink: &mut dyn Sink,
        frame: &Frame<'_>,
    ) -> Result<(), InteropError> {
        // SAFETY: the caller's guarantee
        unsafe { self.0.into_sink((), sink, frame) }
    }

    fn script_type() -> ScriptTypeDescriptor {
        <f32 as IntoSink>::script_type()
    }
}

#[derive(Clone, Reflect)]
pub struct MyFunkyRope {
    length: Meters,
}

// these can all participate in bindings now

#[script_bindings(remote, in_namespace = "bms.world")]
impl World {
    pub fn my_funky_function(a: MyFunkyArgumentType) -> MyFunkyReturnType {
        match a {
            MyFunkyArgumentType::Nil => MyFunkyReturnType::Nil,
            MyFunkyArgumentType::Number(n) => MyFunkyReturnType::Number(n),
            MyFunkyArgumentType::HandleToSprite(handle) => {
                MyFunkyReturnType::HandleToSprite(handle)
            }
        }
    }

    pub fn my_funky_rope() -> V<MyFunkyRope> {
        V(MyFunkyRope {
            length: Meters(5.0),
        })
    }
}
callback_labels!(OnExample => "on_example");
pub fn main() {
    let mut app = App::new();
    // required for bindings to actually be visibly
    register_functions(app.world_mut());

    // types scripts get references to have to be registered. `MyFunkyRope` brings the type of its field, `Meters`
    app.register_type::<MyFunkyArgumentType>()
        .register_type::<MyFunkyRope>();

    // without this `rope.length` is a reference to a `Meters`. Has to happen before the app starts
    app.world_mut()
        .get_resource_or_init::<AppReprRegistry>()
        .0
        .register_value::<Meters>();

    app.add_plugins(DefaultPlugins)
        .add_plugins(BMSPlugin)
        .add_systems(
            Startup,
            move |mut commands: Commands,
                  script_schema: Res<ScriptSchema>,
                  mut script_assets: ResMut<Assets<ScriptAsset>>,
                  mut callbacks: MessageWriter<ScriptCallbackMessage>| {
                let content = r#"
                    local world = import_namespace("bms.world")

                    function on_example(my_funky_argument_payload)
                        print("input:", my_funky_argument_payload)
                        local output = world.my_funky_function(my_funky_argument_payload)
                        print("output:", output)

                        local rope = world.my_funky_rope()
                        print("length:", rope.length) -- a number, 5.0
                        rope.length = rope.length * 2
                        print("doubled:", rope.length)
                        return output
                    end
                "#;
                let script_asset = ScriptAsset::new(content).with_language(Language::Lua);
                let handle = script_assets.add(script_asset);
                let attachment = ScriptAttachment::StaticScript(handle.clone());

                let reference_payload = ReflectReference::allocated(
                    MyFunkyArgumentType::Number(2),
                    &script_schema.schema,
                )
                .expect("the type is registered");

                commands.queue(AttachScript::<LuaScriptingPlugin>::new(attachment.clone()));
                callbacks.write(
                    ScriptCallbackMessage::new_for_static_script(
                        OnExample,
                        vec![ScriptValue::Reference(reference_payload)],
                        handle,
                    )
                    .with_response(),
                );
            },
        )
        .add_systems(Update, event_handler::<OnExample, LuaScriptingPlugin>);

    app.run();
}
