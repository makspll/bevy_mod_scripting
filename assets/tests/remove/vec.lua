local world = import_namespace("bms.world")
local res_type = world.get_type_by_name("test_utils::test_data::TestResourceWithVariousFields")
local res = assert(world.get_resource(res_type))

local removed = res.vec_usize:remove(5)

assert(removed == 5, "Remove did not work")

local length = #res.vec_usize
for _, position in ipairs({ 0, -1, -1.0 }) do
    local ok, err = pcall(function() res.vec_usize:remove(position) end)
    assert(not ok and tostring(err):find("positions start at 1", 1, true), tostring(err))
end
assert(#res.vec_usize == length, "an element was removed before the first position")
