-- LuaJIT views of components, see view.rs. Loaded once per Lua state with the private FFI library; returns `define`,
-- `new_view` and `view_reference`.
--
-- Hot paths (field reads and writes of views whose epochs hold) are FFI loads and stores only: no C function, no FFI
-- call (the JIT assumes those write any memory, so it can't keep the epochs out of loops), so loops over views compile
-- to plain loads and stores. Everything else goes through the view's reference.
local ffi, resolve_address, structural_address, context_address, header_size, target_size, view_to_reference,
    paranoid = ...

local cast, istype, offsetof, sizeof, copy, typeof = ffi.cast, ffi.istype, ffi.offsetof, ffi.sizeof, ffi.copy,
    ffi.typeof
local error, type, tostring, tonumber, ipairs, unpack = error, type, tostring, tonumber, ipairs, unpack

ffi.cdef [[
typedef struct bms_view_header {
    uint64_t structural; uint64_t context; uintptr_t address; uintptr_t changed_tick; uint64_t entity;
    uint32_t component; uint32_t this_run; uint32_t offset; uint32_t path;
} bms_view_header;
typedef struct bms_view_target { uintptr_t address; uintptr_t changed_tick; uint32_t this_run; } bms_view_target;
typedef int32_t (*bms_view_resolve_fn)(uint64_t entity, uint32_t component, bool write, bms_view_target *out);
]]
if sizeof("bms_view_header") ~= header_size or sizeof("bms_view_target") ~= target_size then
    error("the layouts of BMS views differ between Rust and LuaJIT")
end

local HEADER_PTR = typeof("bms_view_header *")
-- every view type: `bms_view_header`'s fields, `const` (scripts can't forge a view), so views are made from scalars
-- (the JIT compiles those, not copies of structs). LuaJIT finds a cdata's fields before its `__index`, so they have
-- names no component field has
local VIEW_STRUCT = [[struct {
    const uint64_t _bms_structural; const uint64_t _bms_context; const uintptr_t _bms_address;
    const uintptr_t _bms_changed_tick; const uint64_t _bms_entity; const uint32_t _bms_component;
    const uint32_t _bms_this_run; const uint32_t _bms_offset; const uint32_t _bms_path;
}]]
local BYTES = typeof("uint8_t *")
-- a changed tick: a `Tick` is a `u32` (`TICK_IS_U32` in bevy_mod_scripting_world)
local TICK = typeof("uint32_t *")
local resolve = cast("bms_view_resolve_fn", resolve_address)
-- read through non-const pointers: they change between accesses
local STRUCTURAL = cast("uint64_t *", structural_address)
local CONTEXT = cast("uint64_t *", context_address)
local TARGET = ffi.new("bms_view_target")
local FAILURES = {
    "the component of this view no longer exists",
    "the component of this view can't be accessed here",
    "looking up the component of this view panicked",
}

-- the address of the viewed value, its row's changed tick (0: read only) and the running tick
local function target(header, write)
    if header._bms_structural == STRUCTURAL[0] and header._bms_context == CONTEXT[0] then
        if paranoid then
            -- debug builds look every access up again: a stale cached address means an epoch bump is missing
            if resolve(header._bms_entity, header._bms_component, false, TARGET) ~= 0
                or TARGET.address ~= header._bms_address then
                error("a BMS view's cached address is stale: a structural change didn't bump the epoch")
            end
        end
        return header._bms_address + header._bms_offset, header._bms_changed_tick, header._bms_this_run
    end
    local failure = resolve(header._bms_entity, header._bms_component, write, TARGET)
    if failure ~= 0 then
        error(FAILURES[failure] or "the component of this view can't be found", 3)
    end
    return TARGET.address + header._bms_offset, TARGET.changed_tick, TARGET.this_run
end

-- field paths from the component, as reflection paths for references: `PATH_NAMES[id]`
local PATH_NAMES = { [0] = {} }
local CHILDREN = { [0] = {} }
local function child_path(parent, name)
    local children = CHILDREN[parent]
    local id = children[name]
    if id == nil then
        id = #PATH_NAMES + 1
        local names = { unpack(PATH_NAMES[parent]) }
        names[#names + 1] = name
        PATH_NAMES[id], CHILDREN[id] = names, {}
        children[name] = id
    end
    return id
end

local IS_VIEW = {}

-- the reference a view stands for
local function reference_of(view)
    local entity = view._bms_entity
    return view_to_reference(tonumber(entity % 4294967296ULL), tonumber(entity / 4294967296ULL),
        view._bms_component, unpack(PATH_NAMES[view._bms_path]))
end

local function unview(value)
    if type(value) == "cdata" and IS_VIEW[tonumber(typeof(value))] then
        return reference_of(value)
    end
    return value
end

-- the path of the field `name` (then `payload_name`, for options) of a value at `parent`
local function field_path(parent, name, payload_name)
    local path = child_path(parent, name)
    if payload_name then
        path = child_path(path, payload_name)
    end
    return path
end

-- a view of a field of `view`'s value: `offset` from it, at `path`, `root_path` if the view is a component (most are:
-- known when the getter is made, without the path lookups which double the cost of `t.translation.x` in loops)
local function sub_view(VIEW, view, offset, root_path, name, payload_name)
    local path = root_path
    if view._bms_path ~= 0 then
        path = field_path(view._bms_path, name, payload_name)
    end
    -- not a tail call (here and in the metamethods): the JIT can't return from one through a metamethod's frame
    local child = VIEW(view._bms_structural, view._bms_context, view._bms_address, view._bms_changed_tick, view._bms_entity, view._bms_component,
        view._bms_this_run, view._bms_offset + offset, path)
    return child
end

local VIEWS, DECLARED = {}, {}

-- the view type of a struct overlay, see `describe` in view.rs
local function view_type(description)
    local name = description.name
    if VIEWS[name] then
        return VIEWS[name]
    end
    local VIEW = typeof(VIEW_STRUCT)
    VIEWS[name] = VIEW
    IS_VIEW[tonumber(VIEW)] = true
    local P = typeof(name .. " *")
    local getters, setters = {}, {}

    for _, field in ipairs(description.fields) do
        local key = field.name
        if field.kind == "scalar" then
            getters[key] = function(_, address)
                local value = cast(P, address)[key]
                -- 64-bit integers are cdata: numbers, like the values of references
                if type(value) == "cdata" then return tonumber(value) end
                return value
            end
            if not field.read_only then
                setters[key] = function(address, value) cast(P, address)[key] = value end
            end
        elseif field.kind == "struct" then
            local SUB = view_type(field.type)
            local VALUE = typeof(field.type.name)
            local offset, size = offsetof(name, key), sizeof(field.type.name)
            local root_path = field_path(0, key)
            getters[key] = function(view)
                local child = sub_view(SUB, view, offset, root_path, key)
                return child
            end
            if not field.read_only then
                -- copies another view of the same type, or a value of it; anything else writes through references
                setters[key] = function(address, value)
                    local from
                    if istype(SUB, value) then
                        from = cast(BYTES, (target(value, false)))
                    elseif istype(VALUE, value) then
                        from = value
                    else
                        return false
                    end
                    copy(cast(BYTES, address) + offset, from, size)
                end
            end
        elseif field.kind == "option" then
            local NONE, payload = field.none_tag, field.payload
            if payload.kind == "scalar" then
                getters[key] = function(_, address)
                    local option = cast(P, address)[key]
                    if option.tag == NONE then return nil end
                    local value = option.Some._0
                    if type(value) == "cdata" then return tonumber(value) end
                    return value
                end
            elseif payload.kind == "struct" then
                local SUB = view_type(payload.type)
                -- the payload's offset in the struct: its address from a null struct pointer (nothing is read)
                local offset = tonumber(cast("uintptr_t", cast(BYTES, cast(P, nil)[key].Some._0)))
                local root_path = field_path(0, key, "_0")
                getters[key] = function(view, address)
                    if cast(P, address)[key].tag == NONE then return nil end
                    local child = sub_view(SUB, view, offset, root_path, key, "_0")
                    return child
                end
            end
        end
    end

    local metatable = {}
    metatable.__index = function(view, key)
        local get = getters[key]
        if get ~= nil then
            local value = get(view, (target(view, false)))
            return value
        end
        return reference_of(view)[key]
    end
    metatable.__newindex = function(view, key, value)
        local set = setters[key]
        if set ~= nil then
            local address, changed_tick, this_run = target(view, true)
            if changed_tick ~= 0 and set(address, value) ~= false then
                cast(TICK, changed_tick)[0] = this_run
                return
            end
        end
        reference_of(view)[key] = unview(value)
    end
    metatable.__tostring = function(view) return tostring(reference_of(view)) end
    metatable.__eq = function(a, b) return unview(a) == unview(b) end
    metatable.__lt = function(a, b) return unview(a) < unview(b) end
    metatable.__le = function(a, b) return unview(a) <= unview(b) end
    metatable.__add = function(a, b) return unview(a) + unview(b) end
    metatable.__sub = function(a, b) return unview(a) - unview(b) end
    metatable.__mul = function(a, b) return unview(a) * unview(b) end
    metatable.__div = function(a, b) return unview(a) / unview(b) end
    metatable.__mod = function(a, b) return unview(a) % unview(b) end
    metatable.__pow = function(a, b) return unview(a) ^ unview(b) end
    metatable.__unm = function(a) return -reference_of(a) end
    metatable.__len = function(a) return #reference_of(a) end
    ffi.metatype(VIEW, metatable)
    return VIEW
end

-- declares the C types of an overlay (each once) and builds its view type
local function define(declarations, description)
    for _, declaration in ipairs(declarations) do
        local name, cdef = declaration[1], declaration[2]
        local declared = DECLARED[name]
        if declared == nil then
            ffi.cdef(cdef)
            DECLARED[name] = cdef
        elseif declared ~= cdef then
            error("two different overlays are named `" .. name .. "` in C, rename one with `#[c_name = \"..\"]`")
        end
    end
    view_type(description)
end

-- a view of the overlay `name` from the header at `header_address`
local function new_view(name, header_address)
    local header = cast(HEADER_PTR, header_address)
    return VIEWS[name](header.structural, header.context, header.address, header.changed_tick, header.entity,
        header.component, header.this_run, header.offset, header.path)
end

-- the reference a view stands for, or nil
local function view_reference(value)
    if type(value) == "cdata" and IS_VIEW[tonumber(typeof(value))] then
        return reference_of(value)
    end
    return nil
end

return { define = define, new_view = new_view, view_reference = view_reference }
