local world = import_namespace("bms.world")
local resource = world.get_type_by_name("test_utils::test_data::TestResource")

local retrieved = world.get_resource(resource)
assert(retrieved ~= nil, "Resource should exist")
assert_throws(function() world.query():component(resource) end, "is a resource, not a component")
assert(retrieved.bytes[2] == 1, "Resource should have default value but got resource with #retrieved.bytes[1]: " .. tostring(retrieved.bytes[2]))
