local ScriptAttachment = import_namespace("bms").ScriptAttachment
local bms = import_namespace("bms")
local world = import_namespace("bms.world")
runs = {}

function on_test()
    local post_update_schedule = assert(world.get_schedule_by_name("PostUpdate"))
    local script_attachment = ScriptAttachment.new_entity_script(assert(bms.current_entity()), assert(bms.current_script()))

    world.add_system(
        post_update_schedule,
        bms.system_builder("my_importing_system", script_attachment)
    )
    export_namespace("script.parallel", "answer", "answer")

    return true
end

function answer() return 42 end

-- a non-exclusive system can only access what it declared, `import_namespace` must not need anything else
function my_importing_system()
    runs[#runs + 1] = "my_importing_system"

    local bevy_transform = import_namespace("transform")
    assert(bevy_transform.Transform ~= nil, "Transform should be importable from a system")
    assert(import_namespace("bms").ScriptAttachment ~= nil)
    assert(import_namespace("bms").conditions ~= nil, "values should be importable from a system")

    local ok, err = pcall(import_namespace, "not_a_namespace")
    assert(not ok and tostring(err):find("does not exist", 1, true), tostring(err))

    -- another system could be running the script which exports it
    ok, err = pcall(import_namespace("script.parallel").answer)
    assert(not ok and tostring(err):find("in parallel", 1, true), tostring(err))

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
