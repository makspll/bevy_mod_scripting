//! Every function that touches the Lua stack.
//!
//! - [`table`]: tables, and passing them to and from Rust
//! - [`call`]: running code, and its errors
//! - [`errors`]: the errors of Rust functions
//! - [`globals`]: building the global table of scripts
//! - `strict`: the functions which are restricted by the feature `strict_sandbox`
//! - [`interrupts`]: stopping scripts which run for too long
//! - [`functions`]: functions called by Lua, and Lua's called by Rust
//! - [`types`]: types and enum variants
//! - [`references`]: references to values in the world
//! - [`operators`]: the operators of references and variants
//! - [`userdata`]: what those have in common
//! - [`value`]: values crossing between Rust and the stack
//!
//! They all start with `lua_`, like Lua's own. Lua's don't have underscores after that: `lua_rawget` is Lua's,
//! `lua_raw_get_field` is from here.
//!
//! # Notation
//!
//! Each function starts with its effect on the stack, like in the
//! [Lua manual](https://www.lua.org/manual/5.4/manual.html#4.6), `[-o, +p, x]`:
//!
//! - `o`: how many values it pops
//! - `p`: how many values it pushes, after popping. `x|y` is either, depending on the situation, and `?` means it depends on
//!   what is on the stack
//! - `x`: the errors it can raise
//!     - `-`: none
//!     - `m`: only out of memory
//!     - `e`: any, it can run script code
//!
//! `Stack:` shows the values it uses from bottom to top, before and after.
//!
//! # Safety
//!
//! All of them need a valid `state`, with free stack slots for what they push and use in between (Lua guarantees 20 to a
//! function it calls, and a new state has as many). Beyond that:
//!
//! - An error jumps straight to the closest protected call, without dropping anything: no caller in between may have
//!   something to drop.
//! - `m` errors only happen while a script runs, see `VmData::in_script` in the `vm` module. Rust code running outside of
//!   scripts can treat `m` as `-`.
//! - Only absolute indices (from 1, the bottom) stay the same when something is pushed. Relative ones (from -1, the top) are
//!   resolved before a function pushes anything.

pub(crate) mod call;
pub(crate) mod errors;
pub(crate) mod functions;
pub(crate) mod globals;
pub(crate) mod interrupts;
pub(crate) mod operators;
pub(crate) mod references;
#[cfg(feature = "strict_sandbox")]
mod strict;
pub(crate) mod table;
pub(crate) mod types;
mod userdata;
pub(crate) mod value;
