---@meta

---Calls `f`, which must throw an error matching the regex `pattern`.
---@param f fun()
---@param pattern string
function assert_throws(f, pattern) end
