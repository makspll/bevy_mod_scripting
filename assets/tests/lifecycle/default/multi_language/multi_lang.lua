local unloaded = false

function on_test()
    return unloaded and "Unloaded Lua!" or "Hi from Lua!"
end

function on_script_unloaded()
    unloaded = true
end
