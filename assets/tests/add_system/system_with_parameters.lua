local ScriptAttachment = import_namespace("bms").ScriptAttachment
local bms = import_namespace("bms")
local world = import_namespace("bms.world")
runs = {}
local ResourceTypeA = world.get_type_by_name("test_utils::test_data::TestResource")
local ResourceTypeB = world.get_type_by_name("test_utils::test_data::TestResourceWithVariousFields")
local ComponentA = world.get_type_by_name("test_utils::test_data::CompWithFromWorldAndComponentData")
local ComponentB = world.get_type_by_name("test_utils::test_data::CompWithDefaultAndComponentData")

function on_test()
    local post_update_schedule = assert(world.get_schedule_by_name("PostUpdate"))


    local script_attachment = ScriptAttachment.new_entity_script(assert(bms.current_entity()), assert(bms.current_script()))
    local entity = world.spawn()
    local entity2 = world.spawn()


    world.add_default_component(entity, ComponentA)
    world.add_default_component(entity, ComponentB)
    world.add_default_component(entity2, ComponentA)
    world.add_default_component(entity2, ComponentB)


    world.add_system(
        post_update_schedule,
        bms.system_builder("my_parameterised_system", script_attachment)
        :resource(ResourceTypeA)
        :query(world.query():component(ComponentA):component(ComponentB))
        :resource(ResourceTypeB)
    )

    return true
end

function my_parameterised_system(resourceA, query, resourceB)
    print("my_parameterised_system")
    runs[#runs + 1] = "my_non_exclusive_system"

    assert(resourceA ~= nil, "Expected to get resource but got nil")
    assert(query ~= nil, "Expected to get query but got nil")
    assert(resourceB ~= nil, "Expected to get resource but got nil")

    assert(#resourceA.bytes == 6, "Expected 6 bytes, got: " .. #resourceA.bytes)
    assert(resourceB.string == "Initial Value", "Expected 'Initial Value', got: " .. resourceB.string)
    -- iterating again starts over
    for _ = 1, 2 do
        local results = 0
        for entity, componentA, componentB in query:iter() do
            results = results + 1
            assert(entity ~= nil, "Expected the entity first")
            assert(componentA[1] == "Default", "Expected 'Default', got: " .. componentA[1])
            assert(componentB[1] == "Default", "Expected 'Default', got: " .. componentB[1])
        end
        assert(results == 2, "Expected 2 results, got: " .. results)
    end
    -- errors inside systems are only logged, so record that we got to the end
    runs[#runs + 1] = "finished"
end

function on_test_post_update()
    return true
end

function on_test_last()
    assert(#runs == 2 and runs[2] == "finished", "the system did not finish, runs: " .. table.concat(runs, ","))
    return true
end
