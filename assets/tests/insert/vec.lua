local world = import_namespace("bms.world")
local res_type = world.get_type_by_name("test_utils::test_data::TestResourceWithVariousFields")
local res = assert(world.get_resource(res_type))

res.vec_usize:insert(2, 42)

assert(res.vec_usize[2] == 42, "insert did not work")

local length = #res.vec_usize
for _, position in ipairs({ 0, -1, -1.0 }) do
    local ok, err = pcall(function() res.vec_usize:insert(position, 42) end)
    assert(not ok and tostring(err):find("positions start at 1", 1, true), tostring(err))
end
assert(#res.vec_usize == length, "an element was inserted before the first position")

-- a map's keys aren't positions
res.usize_map:insert(0, "zero")
res.usize_map:insert(5, "five")
assert(res.usize_map[0] == "zero" and res.usize_map[5] == "five", "map keys were shifted")
