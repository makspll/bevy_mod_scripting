//! The feature `strict_sandbox`: scripts get restricted versions of the functions which could get around a time limit.
//!
//! C functions aren't interrupted, see [`interrupts`](super::interrupts). Most take about as long as reading the memory they are given,
//! which the memory limit bounds. The ones here can take much longer, or forever.

use std::{ffi::c_int, slice};

use mlua_sys::*;

use super::{call::lua_call_wrapped, globals::lua_wrap_field, interrupts::lua_raise_stopped};
use crate::vm::VmData;

/// The functions of a library to replace, and with what.
type Restricted = &'static [(&'static str, lua_CFunction)];

/// Of the library `string`. Luau interrupts matching patterns, but not finding plain text.
pub(super) const STRING: Restricted = &[
    ("find", lua_find),
    #[cfg(feature = "luau")]
    ("split", lua_split),
    #[cfg(not(feature = "luau"))]
    ("match", lua_match),
    #[cfg(not(feature = "luau"))]
    ("gsub", lua_match),
    #[cfg(not(feature = "luau"))]
    ("gmatch", lua_match_all),
    // 5.1 still has the old name of `gmatch`
    #[cfg(feature = "lua51")]
    ("gfind", lua_match_all),
    #[cfg(not(any(feature = "luajit", feature = "luau")))]
    ("rep", lua_repeat),
];

/// Of the library `table`.
pub(super) const TABLE: Restricted = &[
    #[cfg(any(feature = "lua51", feature = "luajit"))]
    ("insert", lua_check_insert),
    #[cfg(any(feature = "lua51", feature = "lua52", feature = "luajit"))]
    ("sort", lua_sort),
    #[cfg(any(feature = "lua53", feature = "lua54"))]
    ("sort", lua_check_list),
    #[cfg(any(feature = "lua52", feature = "lua53", feature = "lua54"))]
    ("insert", lua_check_list),
    #[cfg(any(feature = "lua52", feature = "lua53", feature = "lua54"))]
    ("remove", lua_check_list),
    #[cfg(any(feature = "lua53", feature = "lua54"))]
    ("concat", lua_check_concat),
    #[cfg(any(feature = "lua53", feature = "lua54"))]
    ("move", lua_check_move),
];

/// `[-0, +0, m]` Replaces the functions of the library on top.
///
/// ```text
/// Stack: .. library  ->  .. library
/// ```
///
/// # Safety
/// See [`stack`](super). There is a table on top, a copy only scripts use.
pub(super) unsafe fn lua_restrict_library(state: *mut lua_State, functions: Restricted) {
    for (name, function) in functions {
        // SAFETY: promised by the caller, the functions are called with those they replace
        unsafe { lua_wrap_field(state, -1, name, *function) };
    }
}

/// How many characters a call can compare at most. That takes some milliseconds.
const MAX_STEPS: f64 = 1e7;

/// `[-?, +?, e]` Lua's `string.find`.
///
/// ```text
/// Stack: text pattern [init [is_plain]]  ->  results..
/// ```
///
/// # Safety
/// Only called by Lua, with Lua's `string.find` as the first upvalue.
unsafe extern "C-unwind" fn lua_find(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, and nothing here needs dropping
    unsafe {
        let (text, pattern) = (lua_check_bytes(state, 1), lua_check_bytes(state, 2));
        let is_plain = lua_toboolean(state, 4) != 0
            || !pattern.iter().any(|byte| b"^$*+?.([%-".contains(byte));
        let steps = match is_plain {
            true => find_steps(text.len(), pattern),
            #[cfg(feature = "luau")]
            false => 0.,
            #[cfg(not(feature = "luau"))]
            false => match_steps(text.len(), pattern, true),
        };
        lua_check_steps(state, steps);
        lua_call_wrapped(state)
    }
}

/// `[-?, +?, e]` Luau's `string.split`.
///
/// ```text
/// Stack: text [separator]  ->  parts
/// ```
///
/// # Safety
/// Only called by Lua, with Luau's `string.split` as the first upvalue.
#[cfg(feature = "luau")]
unsafe extern "C-unwind" fn lua_split(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, and nothing here needs dropping
    unsafe {
        if lua_type(state, 2) > LUA_TNIL {
            let (text, separator) = (lua_check_bytes(state, 1), lua_check_bytes(state, 2));
            lua_check_steps(state, find_steps(text.len(), separator));
        }
        lua_call_wrapped(state)
    }
}

/// `[-?, +?, e]` Lua's `string.match` or `string.gsub`.
///
/// ```text
/// Stack: text pattern arguments..  ->  results..
/// ```
///
/// # Safety
/// Only called by Lua, with one of those as the first upvalue.
#[cfg(not(feature = "luau"))]
unsafe extern "C-unwind" fn lua_match(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, and nothing here needs dropping
    unsafe {
        let (text, pattern) = (lua_check_bytes(state, 1), lua_check_bytes(state, 2));
        lua_check_steps(state, match_steps(text.len(), pattern, true));
        lua_call_wrapped(state)
    }
}

/// `[-?, +1, e]` Lua's `string.gmatch`, where `^` is a character like any other. All matches together take as long as one of the others.
///
/// ```text
/// Stack: text pattern [init]  ->  iterator
/// ```
///
/// # Safety
/// Only called by Lua, with Lua's `string.gmatch` as the first upvalue.
#[cfg(not(feature = "luau"))]
unsafe extern "C-unwind" fn lua_match_all(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, and nothing here needs dropping
    unsafe {
        let (text, pattern) = (lua_check_bytes(state, 1), lua_check_bytes(state, 2));
        lua_check_steps(state, match_steps(text.len(), pattern, false));
        lua_call_wrapped(state)
    }
}

/// `[-0, +0, e]` The string argument at `index`, or an error.
///
/// # Safety
/// See [`stack`](super). The running function was called by Lua, keeps the argument while it uses the bytes, and has nothing to drop.
unsafe fn lua_check_bytes<'a>(state: *mut lua_State, index: c_int) -> &'a [u8] {
    let mut len = 0;
    // SAFETY: promised by the caller, and Lua doesn't move strings
    unsafe {
        let bytes = luaL_checklstring(state, index, &mut len);
        slice::from_raw_parts(bytes.cast(), len)
    }
}

/// `[-0, +0, e]` Raises an error if a call takes more than [`MAX_STEPS`]. Stops the script before a slow one if it is time to, as there
/// can be many before Lua interrupts it.
///
/// # Safety
/// See [`stack`](super). The running function was called by Lua, and the caller has nothing to drop.
unsafe fn lua_check_steps(state: *mut lua_State, steps: f64) {
    // SAFETY: promised by the caller
    unsafe {
        if steps > MAX_STEPS {
            luaL_argerror(
                state,
                2,
                c"could take too long in a string this long".as_ptr(),
            );
        }
        let data = VmData::of(state);
        if steps > 10_000. && data.interrupts.stops(data) {
            lua_raise_stopped(state);
        }
    }
}

/// How many steps it takes to find plain text, at worst. Looking for its first character and comparing go by many bytes at once.
fn find_steps(text_len: usize, plain: &[u8]) -> f64 {
    text_len as f64 * (0.1 + (plain.len() / 16) as f64)
}

/// How many steps it takes to match `pattern`, at worst.
///
/// Lua tries every way to split the text between the repeated items (`*`, `+`, `-`) which come before one that can fail, from every
/// character of the text. For `r` of them, that is `text_len + 1 + r` choose `r`.
#[cfg(not(feature = "luau"))]
fn match_steps(text_len: usize, pattern: &[u8], can_be_anchored: bool) -> f64 {
    let (is_anchored, mut rest) = match pattern {
        [b'^', rest @ ..] if can_be_anchored => (true, rest),
        _ => (false, pattern),
    };
    let (mut repeated, mut optional, mut scans) = (0, 0, 0);
    let mut ends_repeated = false;
    while !rest.is_empty() {
        let (len, can_repeat) = match rest {
            // captures always match
            [b'(' | b')', ..] => {
                rest = &rest[1..];
                continue;
            }
            // balanced text and what a capture matched can be as long as the text
            [b'%', b'b' | b'0'..=b'9', ..] => {
                scans += 1;
                (if rest[1] == b'b' { 4 } else { 2 }, false)
            }
            [b'%', b'f', set @ ..] => (2 + set_len(set), false),
            [b'%', ..] => (2, true),
            [b'[', ..] => (set_len(rest), true),
            _ => (1, true),
        };
        rest = rest.get(len..).unwrap_or_default();
        ends_repeated = false;
        match rest {
            [b'*' | b'+' | b'-', after @ ..] if can_repeat => {
                repeated += 1;
                ends_repeated = true;
                rest = after;
            }
            [b'?', after @ ..] if can_repeat => {
                optional += 1;
                rest = after;
            }
            _ => {}
        }
    }
    // nothing after it can fail
    if ends_repeated {
        repeated -= 1;
    }
    if !is_anchored {
        repeated += 1;
    }
    let ways: f64 = (1..=repeated)
        .map(|index| (text_len + 1 + index) as f64 / index as f64)
        .product();
    ways * 2_f64.powi(optional) * (pattern.len() + scans * text_len) as f64
}

/// The length of the `[set]` at the start of a pattern.
#[cfg(not(feature = "luau"))]
fn set_len(pattern: &[u8]) -> usize {
    let mut index = if pattern.get(1) == Some(&b'^') { 2 } else { 1 };
    // the first character can't end it
    loop {
        index += if pattern.get(index) == Some(&b'%') {
            2
        } else {
            1
        };
        match pattern.get(index) {
            Some(b']') => return index + 1,
            Some(_) => {}
            None => return pattern.len(),
        }
    }
}

/// `[-?, +1, e]` Lua's `string.rep`, which would also repeat nothing as often as it is told.
///
/// ```text
/// Stack: text count [separator]  ->  repeated
/// ```
///
/// # Safety
/// Only called by Lua, with Lua's `string.rep` as the first upvalue.
#[cfg(not(any(feature = "luajit", feature = "luau")))]
unsafe extern "C-unwind" fn lua_repeat(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, and nothing here needs dropping
    unsafe {
        let is_empty =
            |index| lua_type(state, index) == LUA_TSTRING && lua_rawlen(state, index) == 0;
        // 5.1 ignores the separator
        let has_separator = cfg!(not(feature = "lua51")) && lua_type(state, 3) > LUA_TNIL;
        if is_empty(1) && (!has_separator || is_empty(3)) {
            luaL_checkinteger(state, 2);
            lua_settop(state, 1); // text
            return 1;
        }
        lua_call_wrapped(state)
    }
}

/// `[-?, +0, e]` Lua's `table.sort` before 5.3, whose time is quadratic for lists made for it. If it is to use `<`, this passes a function
/// doing the same, which can stop the script.
///
/// ```text
/// Stack: list [comparator]  ->
/// ```
///
/// # Safety
/// Only called by Lua, with Lua's `table.sort` as the first upvalue.
#[cfg(any(feature = "lua51", feature = "lua52", feature = "luajit"))]
unsafe extern "C-unwind" fn lua_sort(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, and nothing here needs dropping
    unsafe {
        #[cfg(feature = "lua52")]
        lua_reject_len(state);
        if lua_type(state, 2) <= LUA_TNIL && VmData::of(state).interrupts.is_set() {
            luaL_checktype(state, 1, LUA_TTABLE);
            lua_settop(state, 1); // list
            lua_pushcfunction(state, lua_is_less); // list comparator
        }
        lua_call_wrapped(state)
    }
}

/// `[-2, +1, e]` `a < b`, which stops the script like [`lua_interrupt`](super::interrupts::lua_interrupt).
///
/// ```text
/// Stack: a b  ->  boolean
/// ```
///
/// # Safety
/// Only called by Lua, as the comparator of [`lua_sort`].
#[cfg(any(feature = "lua51", feature = "lua52", feature = "luajit"))]
unsafe extern "C-unwind" fn lua_is_less(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, and nothing here needs dropping
    unsafe {
        let data = VmData::of(state);
        if data.interrupts.count_call() && data.interrupts.stops(data) {
            lua_raise_stopped(state);
        }
        #[cfg(feature = "lua52")]
        let is_less = lua_compare(state, 1, 2, LUA_OPLT);
        #[cfg(not(feature = "lua52"))]
        let is_less = lua_lessthan(state, 1, 2);
        lua_pushboolean(state, is_less); // a b boolean
        1
    }
}

/// `[-?, +0, e]` Lua 5.1's `table.insert`, which moves everything after a position, even if that is far below 1.
///
/// ```text
/// Stack: list [position] value  ->
/// ```
///
/// # Safety
/// Only called by Lua, with Lua's `table.insert` as the first upvalue.
#[cfg(any(feature = "lua51", feature = "luajit"))]
unsafe extern "C-unwind" fn lua_check_insert(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, and nothing here needs dropping
    unsafe {
        if lua_gettop(state) > 2 {
            lua_check_range(state, luaL_checkinteger(state, 2), 0);
        }
        lua_call_wrapped(state)
    }
}

/// `[-?, +?, e]` A function going through its first argument, which must not be a table that lies about its length.
///
/// ```text
/// Stack: list arguments..  ->  results..
/// ```
///
/// # Safety
/// Only called by Lua, with the function as the first upvalue.
#[cfg(any(feature = "lua52", feature = "lua53", feature = "lua54"))]
unsafe extern "C-unwind" fn lua_check_list(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, and nothing here needs dropping
    unsafe {
        lua_reject_len(state);
        lua_call_wrapped(state)
    }
}

/// `[-0, +0, e]` Raises an error if the first argument is a table with a `__len`. Its result can't be checked, as the next one can be
/// another.
///
/// # Safety
/// See [`stack`](super). The running function was called by Lua, and the caller has nothing to drop.
#[cfg(any(feature = "lua52", feature = "lua53", feature = "lua54"))]
unsafe fn lua_reject_len(state: *mut lua_State) {
    // SAFETY: promised by the caller
    unsafe {
        // pushes nothing if there is none
        if lua_type(state, 1) == LUA_TTABLE && luaL_getmetafield(state, 1, c"__len".as_ptr()) != 0 {
            luaL_argerror(
                state,
                1,
                c"tables with a '__len' aren't supported here".as_ptr(),
            );
        }
    }
}

/// `[-?, +1, e]` Lua's `table.concat`, whose arguments can say to go through any range.
///
/// ```text
/// Stack: list [separator [first [last]]]  ->  text
/// ```
///
/// # Safety
/// Only called by Lua, with Lua's `table.concat` as the first upvalue.
#[cfg(any(feature = "lua53", feature = "lua54"))]
unsafe extern "C-unwind" fn lua_check_concat(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, and nothing here needs dropping
    unsafe {
        lua_reject_len(state);
        // the length of the list is fine, `lua_check_range` allows that
        let (first, last) = (luaL_optinteger(state, 3, 1), luaL_optinteger(state, 4, 0));
        lua_check_range(state, first, last);
        lua_call_wrapped(state)
    }
}

/// `[-?, +1, e]` Lua's `table.move`, whose arguments can say to go through any range.
///
/// ```text
/// Stack: from first last to [target]  ->  target
/// ```
///
/// # Safety
/// Only called by Lua, with Lua's `table.move` as the first upvalue.
#[cfg(any(feature = "lua53", feature = "lua54"))]
unsafe extern "C-unwind" fn lua_check_move(state: *mut lua_State) -> c_int {
    // SAFETY: promised by the caller, and nothing here needs dropping
    unsafe {
        let (first, last) = (luaL_checkinteger(state, 2), luaL_checkinteger(state, 3));
        lua_check_range(state, first, last);
        lua_call_wrapped(state)
    }
}

/// `[-0, +0, e]` Raises an error if there are many more elements from `first` to `last` than in the table which is the first argument.
///
/// # Safety
/// See [`stack`](super). The running function was called by Lua, and the caller has nothing to drop.
#[cfg(not(any(feature = "lua52", feature = "luau")))]
unsafe fn lua_check_range(state: *mut lua_State, first: lua_Integer, last: lua_Integer) {
    // SAFETY: promised by the caller
    unsafe {
        let len = match lua_type(state, 1) {
            LUA_TTABLE => lua_rawlen(state, 1) as lua_Integer,
            _ => 0,
        };
        if last.saturating_sub(first) > len + 1_000_000 {
            luaL_error(state, c"too many elements".as_ptr());
        }
    }
}

#[cfg(test)]
mod test {
    use crate::{LuaGlobals, LuaVM};

    #[test]
    fn only_slow_patterns_are_rejected() {
        // methods of strings are restricted even if scripts don't get the library
        for globals in [LuaGlobals::default(), LuaGlobals::default().deny("string")] {
            let mut vm = LuaVM::new(&globals, &Default::default()).unwrap();
            let source = br#"
                local text = ("key = value\n"):rep(100)
                local lines = 0
                for key, value in text:gmatch("(%w+) = (%w+)") do
                    assert(key == "key" and value == "value")
                    lines = lines + 1
                end
                assert(lines == 100)
                assert(select(2, text:gsub("[^%]%s]+", "")) == 300)
                assert(text:rep(1000):find("= value\nx", 1, true) == nil)
                assert((" x y "):match("^%s*(.-)%s*$") == "x y")
                assert(("f(a(b)c) d"):match("%b()") == "(a(b)c)")
                assert(("a.b"):find(".", 1, true) == 2)

                local long = ("a"):rep(20000)
                assert(not pcall(text.find, long:rep(100), long .. "b", 1, true))
            "#;
            vm.exec("a.lua", source).unwrap();

            #[cfg(not(feature = "luau"))]
            vm.exec(
                "a.lua",
                br#"
                local long = ("a"):rep(20000)
                for _, pattern in ipairs({
                    "a-b", "(a*)$", "[]a]-[^%]a]", "^a*a*b", "%f[%w]%w-%W", "%ba*", "(a)%1*b", ("a?"):rep(40) .. ("a"):rep(40),
                }) do
                    for _, name in ipairs({ "find", "match", "gmatch", "gsub" }) do
                        local ok, error = pcall(long[name], long, pattern, "")
                        assert(not ok and error:find("could take too long", 1, true), name .. " " .. pattern .. tostring(error))
                    end
                end
                "#,
            )
            .unwrap();
        }
    }
}
