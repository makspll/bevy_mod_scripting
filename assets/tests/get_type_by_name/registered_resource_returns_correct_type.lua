local world = import_namespace("bms.world")
local type = world.get_type_by_name('test_utils::test_data::TestResource')

local expected = {
    type_name = 'test_utils::test_data::TestResource',
    short_name = 'TestResource',
}

local received = {
    type_name = type:type_name(),
    short_name = type:short_name(),
}

assert(type ~= nil, 'Type not found')
assert(received.type_name == expected.type_name,
    'type_name mismatch, expected: ' .. expected.type_name .. ', got: ' .. received.type_name)
assert(received.short_name == expected.short_name,
    'short_name mismatch, expected: ' .. expected.short_name .. ', got: ' .. received.short_name)
-- resources are passed as the type itself
assert(type == import_namespace("test_utils").TestResource, "expected the TestResource type")
