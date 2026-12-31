-- bevy runs a system querying `A` with `B` in parallel with systems accessing `A` without `B`,
-- so the script system must not reach `A` on entities without `B`, even though it has access to `A`
local ScriptAttachment = import_namespace("bms").ScriptAttachment
local bms = import_namespace("bms")
local world = import_namespace("bms.world")
runs = {}
local ComponentA = world.get_type_by_name("test_utils::test_data::CompWithFromWorldAndComponentData")
local ComponentB = world.get_type_by_name("test_utils::test_data::CompWithDefaultAndComponentData")

function on_test()
    local post_update_schedule = assert(world.get_schedule_by_name("PostUpdate"))
    local script_attachment = ScriptAttachment.new_entity_script(assert(bms.current_entity()), assert(bms.current_script()))

    local matched = world.spawn()
    world.add_default_component(matched, ComponentA)
    world.add_default_component(matched, ComponentB)

    outsider = world.spawn()
    world.add_default_component(outsider, ComponentA)
    assert(world._archetype_of(matched) ~= world._archetype_of(outsider),
        "the entities should live in different archetypes")

    world.add_system(
        post_update_schedule,
        bms.system_builder("my_filtered_system", script_attachment)
        :query(world.query():component(ComponentA):with(ComponentB))
    )

    return true
end

function my_filtered_system(query)
    runs[#runs + 1] = "my_filtered_system"
    local ok, err = pcall(check_accesses, query)
    runs[#runs + 1] = ok and "finished" or tostring(err)
end

function check_accesses(query)
    local next = query:iter()
    local matched, component = next()
    assert(matched and next() == nil, "Expected 1 result")
    assert(component[1] == "Default", "the matched component should be accessible")
    assert(world.get_component(matched, ComponentA)[1] == "Default",
        "the matched component should be accessible through the world too")

    assert_throws(function()
        local component = assert(world.get_component(outsider, ComponentA))
        local _ = component[1]
    end, ".*not matched by any query.*")

    -- `with` filters by `B` without accessing it
    assert_throws(function()
        local component = assert(world.get_component(matched, ComponentB))
        local _ = component[1]
    end, ".*annot claim access.*")
end

function on_test_post_update()
    return true
end

function on_test_last()
    assert(#runs == 2 and runs[2] == "finished", "the system did not finish, runs: " .. table.concat(runs, ","))
    return true
end
