local world = import_namespace("bms.world")
local SimpleType = import_namespace("test_utils").SimpleType
local Resource = world.get_type_by_name("test_utils::test_data::TestResourceWithVariousFields")
local resource = assert(world.get_resource(Resource))

resource.string = "Hello, World!"
resource.bool = true
resource.int = 42
resource.float = 3.0
resource.vec_usize = { 1, 2 }
resource.string_map = { foo = "hello", zoo = "world" }
resource.string_set = { "foo", "zoo" }

assert(resource.string == "Hello, World!", "Expected 'Hello, World!', got " .. resource.string)
assert(resource.bool == true, "Expected true, got " .. tostring(resource.bool))
assert(resource.int == 42, "Expected 42, got " .. resource.int)
assert(resource.float == 3.0, "Expected 3.14, got " .. resource.float)
assert(resource.vec_usize[1] == 1, "Expected 1, got " .. resource.vec_usize[1])
assert(resource.string_map:len() == 2, "Expected 2, got " .. resource.string_map:len())
assert(resource.string_map["foo"] == "hello", "Expected 'hello', got " .. resource.string_map["foo"])
assert(resource.string_map["zoo"] == "world", "Expected 'world', got " .. resource.string_map["zoo"])
assert(resource.string_set["foo"] ~= nil, "Expected something, got " .. resource.string_set["foo"])
local key_simple_type = SimpleType.new({
    inner = "foo"
})
assert(resource.simple_type_map[key_simple_type],
    "Expected 'bar', got " .. tostring(resource.simple_type_map[key_simple_type]))

resource.string = "Goodbye, World!"
resource.bool = false
resource.int = 24
resource.float = 1.0
resource.vec_usize = { 3, 4 }
resource.string_map = { foo = "goodbye", zoo = "world" }
resource.simple_type_map[key_simple_type] = "bye"

assert(resource.string == "Goodbye, World!", "Expected 'Goodbye, World!', got " .. resource.string)
assert(resource.bool == false, "Expected false, got " .. tostring(resource.bool))
assert(resource.int == 24, "Expected 24, got " .. resource.int)
assert(resource.float == 1.0, "Expected 1.41, got " .. resource.float)
assert(resource.string_map:len() == 2, "Expected 2, got " .. resource.string_map:len())
assert(resource.string_map["foo"] == "goodbye", "Expected 'goodbye', got " .. resource.string_map["foo"])
assert(resource.string_map["zoo"] == "world", "Expected 'world', got " .. resource.string_map["zoo"])
assert(resource.simple_type_map[key_simple_type],
    "Expected 'bye', got " .. tostring(resource.simple_type_map[key_simple_type]))

-- bevy registers no `ReflectFromPtr` for tuples and arrays
assert(resource.mixed_tuple[1] == 1 and resource.mixed_tuple[2] == "one")
resource.mixed_tuple[1] = 2
assert(resource.mixed_tuple[1] == 2)
resource.mixed_tuple = { 3, "three" }
assert(resource.mixed_tuple[1] == 3 and resource.mixed_tuple[2] == "three")
assert(resource.mixed_tuple:display():find("three"))
assert(resource.string_array[1] == "foo" and resource.string_array:len() == 2)
resource.string_array[1] = "baz"
assert(resource.string_array[1] == "baz")
resource.string_array = { "a", "b" }
assert(resource.string_array[2] == "b")
assert(resource.string_array:display():find("a"))
