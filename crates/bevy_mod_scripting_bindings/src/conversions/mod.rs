//! Plain data passed by value: enums by the names of their variants ([`by_name`]) and the types deriving
//! `ScriptData` ([`script_data`]). Every other conversion is the call crate's `FromArg` / `IntoSink`.

pub mod by_name;
pub mod script_data;
