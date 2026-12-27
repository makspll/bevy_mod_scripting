local world = import_namespace("bms.world")
local component = world.get_type_by_name("test_utils::test_data::TestComponent")
local entity = assert(world._get_entity_with_test_component("TestComponent"))
local retrieved = world.get_component(entity, component)

assert(retrieved ~= nil, "Component was not found")
assert_throws(function() world.get_resource(component) end, "is a component, not a resource")
assert(retrieved.strings[1] == "Initial", "Component data was not retrieved correctly, retrieved.strings[1] was: " .. retrieved.strings[1])