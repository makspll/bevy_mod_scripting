local world = import_namespace("bms").world
local DynamicComponent = import_namespace("bms").DynamicComponent
function on_test()
    local NewComponent = world.register_new_component("script.test", "ScriptComponentA")

    local new_entity = world.spawn()
    world.insert_component(new_entity, NewComponent, DynamicComponent.new({
        data = "Hello World"
    }))

    local component_instance = assert(world.get_component(new_entity, NewComponent)) --[[@as bms.DynamicComponent]]
    assert(component_instance.data == "Hello World", "unexpected value: " .. component_instance.data)

    component_instance.data = {
        foo = "bar"
    }

    assert(component_instance.data.foo == "bar", "unexpected value: " .. component_instance.data.foo)

    -- with a schema, the data is a C struct: fields read and written in place
    local Vec3 = import_namespace("math").Vec3
    local Schemad = world.register_new_component("script.test", "ScriptComponentSchema", nil, {
        hp = "i32", speed = "f64", alive = "bool", at = "glam::Vec3",
        trail = { "f64", 3 }, inner = { count = "u32" },
    })
    local function component(entity)
        return assert(world.get_component(entity, Schemad)) --[[@as bms.DynamicComponent]]
    end
    local e = world.spawn()
    world.insert_component(e, Schemad, DynamicComponent.new({ data = { hp = 5, at = Vec3.new(1, 2, 3) } }))
    local data = component(e).data
    assert(data.hp == 5 and data.speed == 0 and data.alive == false, "missing fields are zero")
    assert(data.at.y == 2 and data.inner.count == 0 and #data.trail == 0, "overlays, nested structs, arrays")

    data.hp = data.hp - 1
    data.trail[1] = 1.5
    data.trail[#data.trail + 1] = 2.5
    data.at = Vec3.new(4, 5, 6)
    local again = component(e).data
    assert(again.hp == 4 and #again.trail == 2 and again.trail[2] == 2.5 and again.at.x == 4, "written in place")
    assert(not pcall(function() again.trail[4] = 1 end), "arrays are bounded")

    component(e).data = { hp = 9, trail = { 7, 8, 9 } }
    again = component(e).data
    assert(again.hp == 9 and again.speed == 0 and #again.trail == 3 and again.trail[3] == 9, "assigned whole")
    component(e).data.trail = again.trail
    assert(#again.trail == 3, "assigned to itself")
    assert(not pcall(function() component(e).data = { nope = 1 } end), "unknown fields")
    assert(not pcall(function() component(e).data = { trail = { 1, 2, 3, 4 } } end), "too long")

    for _, row in world.query():component(Schemad):iter() do
        row.data.inner.count = row.data.inner.count + 1
    end
    assert(component(e).data.inner.count == 1, "query rows")
    local defaulted = world.spawn()
    world.add_default_component(defaulted, Schemad)
    assert(component(defaulted).data.hp == 0, "default component")
end
