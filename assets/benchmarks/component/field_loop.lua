-- #bench component/field loop
local world = import_namespace("bms").world
local Transform = import_namespace("transform").Transform
local transform_type = world.get_type_by_name("bevy_transform::components::transform::Transform")
local entity = world.spawn()
world.insert_component(entity, transform_type, Transform.from_xyz(1.0, 2.0, 3.0))

-- 100 reads and writes of a component's fields
function bench()
    local transform = world.get_component(entity, transform_type)
    for _ = 1, 100 do
        transform.translation.x = transform.translation.y + 1.0
    end
end
