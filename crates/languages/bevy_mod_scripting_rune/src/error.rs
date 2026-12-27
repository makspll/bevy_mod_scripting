//! Conversions between Rune and BMS errors.
use bevy_mod_scripting_bindings::CallError;
use rune::runtime::{VmError, VmResult};

/// An error which came out of Rune, kept as its message.
#[derive(Debug, Clone)]
pub struct RuneError(pub String);

impl std::fmt::Display for RuneError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RuneError {}

/// Turns an error from running a script into one with the script, the line and what was wrong, i.e. the name of a missing function,
/// which are in the debug information of the compiled script and the script's text.
///
/// The text is the one of the script which the error came from, an error from another script might point at the wrong text.
pub fn describe_vm_error(error: &VmError, sources: &rune::Sources) -> CallError {
    let mut writer = rune::termcolor::NoColor::new(Vec::<u8>::new());
    let message = match error.emit(&mut writer, sources) {
        Ok(()) => String::from_utf8_lossy(&writer.into_inner())
            .trim()
            .to_owned(),
        Err(_) => error.to_string(),
    };
    CallError::external(RuneError(if message.is_empty() {
        error.to_string()
    } else {
        message
    }))
}

/// A trait to convert Rune errors into [`CallError`]
pub trait IntoInteropError {
    /// Convert into [`CallError`]
    fn to_bms_error(self) -> CallError;
}

impl IntoInteropError for VmError {
    fn to_bms_error(self) -> CallError {
        CallError::external(RuneError(self.to_string()))
    }
}

impl IntoInteropError for rune::alloc::Error {
    fn to_bms_error(self) -> CallError {
        CallError::external(RuneError(self.to_string()))
    }
}

impl IntoInteropError for rune::runtime::RuntimeError {
    fn to_bms_error(self) -> CallError {
        CallError::external(RuneError(self.to_string()))
    }
}

/// Turns a BMS result into one Rune can return from a native function, an error aborts the running script.
pub fn vm<T>(result: Result<T, CallError>) -> VmResult<T> {
    match result {
        Ok(value) => VmResult::Ok(value),
        Err(error) => VmResult::err(VmError::panic(error.to_string())),
    }
}
