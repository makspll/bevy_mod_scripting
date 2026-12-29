//! The globals scripts can use.

use std::borrow::Cow;

use bevy_ecs::resource::Resource;

/// Lua's own globals scripts can use, named like `print` or `math` (a whole library). Anything not allowed doesn't exist for
/// scripts, but strings keep their methods without `string`.
///
/// No script can break memory safety with the default ones. They leave out files, processes, C modules, `debug`,
/// `require` and `collectgarbage`. Three always differ from Lua's: `load` only loads source code, `setmetatable` rejects
/// `__gc`, and `os` only has `clock`, `date`, `difftime` and `time`.
///
/// ```
/// # use bevy_mod_scripting_lua2::LuaGlobals;
/// let globals = LuaGlobals::default().deny("print");
/// // SAFETY: the scripts of this app are trusted
/// let globals = unsafe { globals.allow("io") };
/// ```
///
/// To remove a part of a library, run code like `string.dump = nil` in a context initializer.
#[derive(Resource, Clone, Debug)]
pub struct LuaGlobals {
    /// Applied in order, so the last rule about a name wins
    rules: Vec<Rule>,
}

/// What to do with the global of this name.
pub(crate) type Rule = (Cow<'static, str>, Access);

#[derive(Clone, Copy, Debug)]
pub(crate) enum Access {
    Allow,
    Deny,
}

/// Every C function in here must be safe to call with any arguments, and must not give access to anything left out.
const DEFAULT: &[&str] = &[
    "_VERSION",
    "assert",
    "error",
    "getmetatable",
    "ipairs",
    "load",
    "next",
    "pairs",
    "pcall",
    "print",
    "rawequal",
    "rawget",
    "rawlen",
    "rawset",
    "select",
    "setmetatable",
    "tonumber",
    "tostring",
    "type",
    "xpcall",
    "coroutine",
    "math",
    "string",
    "table",
    "utf8",
    "os",
];

/// All scripts get of `os`: the rest runs processes, changes files, or closes the app.
pub(crate) const SAFE_OS: &[&str] = &["clock", "date", "difftime", "time"];

impl Default for LuaGlobals {
    fn default() -> Self {
        let rules = DEFAULT.iter().map(|name| ((*name).into(), Access::Allow));
        Self {
            rules: rules.collect(),
        }
    }
}

impl LuaGlobals {
    /// Gives scripts a global, or a whole library.
    ///
    /// # Safety
    /// Globals which aren't allowed by default can let scripts break memory safety: `io` can write to the memory of the
    /// process through files, `debug` can swap metatables, `package` and `require` load C modules, `loadfile` and `dofile`
    /// load bytecode. Only allow those if every script is trusted.
    pub unsafe fn allow(mut self, name: impl Into<Cow<'static, str>>) -> Self {
        self.rules.push((name.into(), Access::Allow));
        self
    }

    /// Takes a global, or a whole library, away from scripts.
    pub fn deny(mut self, name: impl Into<Cow<'static, str>>) -> Self {
        self.rules.push((name.into(), Access::Deny));
        self
    }

    /// The rules, to apply in order.
    pub(crate) fn rules(&self) -> &[Rule] {
        &self.rules
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::LuaVM;

    #[test]
    fn default_globals_are_sandboxed() {
        let mut vm = LuaVM::new(&LuaGlobals::default(), &Default::default()).unwrap();
        let source = r#"
            for _, name in ipairs { "io", "debug", "package", "require", "loadfile", "dofile", "collectgarbage" } do
                assert(_G[name] == nil, name)
            end
            assert(os.execute == nil and os.time() > 0)
            assert(getmetatable("").__index == string and ("x"):rep(2) == "xx")

            -- chunks see the same globals, whether an `env` is given matters
            assert(load("return _G")() == _G)
            assert(load("return x", "name", "bt", { x = 1 })() == 1)
            assert(not pcall(load("return x", "name", "t", nil)))
            assert(coroutine.wrap(function() return load("return io")() end)() == nil)
            local chunk, error = load(string.dump(function() end))
            assert(chunk == nil and error:find("binary chunk"), error)
            assert(not load(string.dump(function() end), "name", "b"))

            assert(getmetatable(setmetatable({}, { __index = string })).__index == string)
            assert(setmetatable(setmetatable({}, {}), nil))
            local ok, error = pcall(setmetatable, {}, { __gc = function() end })
            assert(not ok and error:find("__gc"), error)
        "#;
        vm.exec("a.lua", source.as_bytes()).unwrap();
    }

    #[test]
    fn the_last_rule_about_a_name_wins() {
        let globals = LuaGlobals::default()
            .deny("print")
            .deny("utf8")
            .deny("load")
            .deny("string")
            .deny("math");
        // SAFETY: the script below is safe
        let globals = unsafe {
            globals
                .allow("io")
                .allow("math")
                .allow("os")
                .allow("package")
        };
        let source = r#"
            assert(print == nil and utf8 == nil and io.open and math.pi)
            assert(string == nil and ("x"):rep(2) == "xx")
            assert(os.time and os.execute == nil and os.getenv == nil)
            -- Lua's own table keeps the original functions
            local lua = package.loaded._G
            assert(load == nil and lua.load(("").dump(function() end)))
            assert(setmetatable ~= lua.setmetatable)
        "#;
        LuaVM::new(&globals, &Default::default())
            .unwrap()
            .exec("a.lua", source.as_bytes())
            .unwrap();

        for name in ["pritn", "os.time"] {
            let error = LuaVM::new(&LuaGlobals::default().deny(name), &Default::default())
                .err()
                .unwrap();
            assert!(error.to_string().contains(name), "{error}");
        }
    }
}
