// The standard way of interacting with reflect types is via R<T> V<T> and M<T> wrappers.
// These do the following under the hood:
// - Claim the necessary access from underlying references
// - read in place, or copy the reflect value out, as needed
// You may want your types to convert from more than just references, i.e. primitives or perhaps from a variety other types.

// you can do this by implementing FromArg and IntoSink as needed

use bevy::{prelude::*, reflect::Typed};
use bevy_mod_scripting::prelude::*;
use bevy_mod_scripting_bindings::{
    Arg, CallError, Frame, FromArg, IntoSink, Schema, ScriptTypeDescriptor, ScriptType, Sink, V,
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

    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, CallError> {
        // SAFETY: the caller's guarantee
        unsafe { <V<Self> as FromArg>::resolve(schema) }
    }

    unsafe fn from_arg(arg: Arg<'_>, resolved: Self::Resolved, frame: &Frame<'_>) -> Result<Self, CallError> {
        match arg {
            Arg::Unit => Ok(Self::Nil),
            Arg::Integer(i) => Ok(Self::Number(i as usize)),
            Arg::Float(f) => Ok(Self::Number(f as usize)),
            // references point into the world, or to values allocated for scripts: copy it out like `V<Self>`
            // SAFETY: the caller's guarantee
            arg => unsafe { <V<Self> as FromArg>::from_arg(arg, resolved, frame) }.map(V::into_inner),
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

    unsafe fn resolve(schema: &Schema) -> Result<Self::Resolved, CallError> {
        // SAFETY: the caller's guarantee
        unsafe { <V<Handle<Image>> as IntoSink>::resolve(schema) }
    }

    unsafe fn into_sink(self, resolved: Self::Resolved, sink: &mut dyn Sink, frame: &Frame<'_>) -> Result<(), CallError> {
        match self {
            // note if we return primitives, the type is no longer callable!
            // i.e. these get converted to primitive lua types
            MyFunkyReturnType::Nil => sink.unit(),
            MyFunkyReturnType::Number(n) => sink.integer(n as i64),
            // references stay callable though, in this case we change the type: the handle is allocated, and
            // scripts get a reference to it
            // SAFETY: the caller's guarantee
            MyFunkyReturnType::HandleToSprite(handle) => return unsafe { V(handle).into_sink(resolved, sink, frame) },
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

// these can both participate in bindings now

#[script_bindings(remote, unregistered)]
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
}
callback_labels!(OnExample => "on_example");
pub fn main() {
    let mut app = App::new();
    // required for bindings to actually be visibly
    register_functions(app.world_mut());

    app.add_plugins(DefaultPlugins)
        .add_plugins(BMSPlugin)
        .add_systems(
            Startup,
            move |mut commands: Commands,
                  mut script_assets: ResMut<Assets<ScriptAsset>>,
                  mut callbacks: MessageWriter<ScriptCallbackMessage>| {
                let content = r#"
                    function on_example(my_funky_argument_payload)
                        print("input:", my_funky_argument_payload)
                        local output = world.my_funky_function(my_funky_argument_payload)
                        print("output:", output)
                        return output
                    end
                "#;
                let script_asset = ScriptAsset::new(content).with_language(Language::Lua);
                let handle = script_assets.add(script_asset);
                let attachment = ScriptAttachment::StaticScript(handle.clone());

                let reference_payload =
                    ReflectReference::new_allocated(MyFunkyArgumentType::Number(2));

                commands.queue(AttachScript::<LuaScriptingPlugin>::new(attachment.clone()));
                callbacks.write(
                    ScriptCallbackMessage::new_for_static_script(
                        OnExample,
                        vec![reference_payload.into()],
                        handle,
                    )
                    .with_response(),
                );
            },
        )
        .add_systems(Update, event_handler::<OnExample, LuaScriptingPlugin>);

    app.run();
}
