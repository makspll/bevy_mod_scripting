local SimpleStruct = import_namespace("test_utils").SimpleStruct
local SimpleTupleStruct = import_namespace("test_utils").SimpleTupleStruct
local bms = import_namespace("bms")
local world = import_namespace("bms.world")

local constructed = SimpleStruct.new({ foo = 123 })
assert(constructed.foo == 123, "expected foo to be 123 but got " .. tostring(constructed.foo))

-- defaults fill in missing fields
local defaulted = SimpleStruct.new({})
assert(defaulted.foo == 0, "expected foo to be 0 but got " .. tostring(defaulted.foo))

-- tuple structs use positional keys, which can also be strings (the declarations only know integer ones)
---@diagnostic disable-next-line: assign-type-mismatch
local tuple_struct = SimpleTupleStruct.new({ ["1"] = 5 })
assert(tuple_struct[1] == 5, "expected first field to be 5 but got " .. tostring(tuple_struct[1]))

-- a list is taken as the fields in order
local positional = SimpleTupleStruct.new({ 9 })
assert(positional[1] == 9, "expected first field to be 9 but got " .. tostring(positional[1]))

-- `construct` works for every type, the same way
local struct_type = world.get_type_by_name("test_utils::test_data::SimpleStruct")
local constructed_via_global = bms.construct(struct_type, { foo = 3 })
assert(constructed_via_global.foo == 3, "expected foo to be 3 but got " .. tostring(constructed_via_global.foo))
local tuple_type = world.get_type_by_name("test_utils::test_data::SimpleTupleStruct")
assert(bms.construct(tuple_type, { 4 })[1] == 4, "expected construct to accept positional fields")

-- types with `ReflectNoTypeFunctions` don't get the shared functions, while the types registrations stand for keep them
assert_throws(function()
    ---@diagnostic disable-next-line: undefined-field
    local _ = bms.ComponentType.new
end, "new")
assert(struct_type.new({ foo = 5 }).foo == 5, "expected a registration to construct the type it stands for")
