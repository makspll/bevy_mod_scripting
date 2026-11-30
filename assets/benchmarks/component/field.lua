-- #bench component/field
local world = import_namespace("bms").world
local Transform = import_namespace("transform").Transform
local transform_type = world.get_type_by_name("bevy_transform::components::transform::Transform")
local entity = world.spawn()
world.insert_component(entity, transform_type, Transform.from_xyz(1.0, 2.0, 3.0))

function bench()
    local transform = world.get_component(entity, transform_type)
    transform.translation.x = transform.translation.y + 1.0
end
