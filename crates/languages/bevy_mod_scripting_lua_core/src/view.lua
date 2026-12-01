-- LuaJIT views of components (view.rs) and query cursors (cursor.rs). Loaded once per Lua state with the private FFI
-- library; returns `define`, `new_view`, `argument` and `lua_implementations`.
--
-- Hot paths (field reads and writes of views whose epochs hold, query rows) are FFI loads and stores only: no C
-- function, no FFI call (the JIT assumes those write any memory, so it can't keep the epochs out of loops), so loops
-- over views compile to plain loads and stores. Everything else goes through references.
local ffi, resolve_address, structural_address, context_address, header_size, target_size, view_to_reference,
    paranoid, value_reference, entity_value, query_cursor, cursor_reference, free_cursor, cursor_sizes = ...

local cast, istype, offsetof, sizeof, copy, typeof = ffi.cast, ffi.istype, ffi.offsetof, ffi.sizeof, ffi.copy,
    ffi.typeof
local error, type, tostring, tonumber, ipairs, unpack, load = error, type, tostring, tonumber, ipairs, unpack, load
local rawequal, setmetatable = rawequal, setmetatable
local concat = table.concat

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

-- C declarations of overlays, each once: `{ { name, cdef } }`, dependencies first
local DECLARED = {}
local function declare(declarations)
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
end

-- values: immutable copies of an overlay type `T`, `struct { const T _bms_value; }` (its fields hidden, so they don't
-- hide methods). Everything but making one goes through the reference to an allocated copy, made by `value_reference`
-- from the bytes and the type's index in Rust (`value_type_index` in view.rs). Being immutable, a value needs one
-- reference: kept while the value lives (by the value object, weakly)
local VALUE_INDEX = {}
local VALUE_REFERENCES = setmetatable({}, { __mode = "k" })
local ADDRESS, BYTES_AT = typeof("uintptr_t"), typeof("const void *")
local function reference_of_value(value)
    local reference = VALUE_REFERENCES[value]
    if reference == nil then
        reference = value_reference(VALUE_INDEX[tonumber(typeof(value))], tonumber(cast(ADDRESS, cast(BYTES_AT, value))))
        VALUE_REFERENCES[value] = reference
    end
    return reference
end

-- what Rust takes for a view or a value (the reference it stands for), else the value itself
local function unview(value)
    if type(value) == "cdata" then
        local ctype = tonumber(typeof(value))
        if IS_VIEW[ctype] then
            return reference_of(value)
        elseif VALUE_INDEX[ctype] then
            return reference_of_value(value)
        end
    end
    return value
end

local VALUE_METATABLE = {
    __index = function(value, key) return reference_of_value(value)[key] end,
    __newindex = function() error("a value can't be changed, assign a new one", 2) end,
    __tostring = function(value) return tostring(reference_of_value(value)) end,
    __eq = function(a, b) return unview(a) == unview(b) end,
    __lt = function(a, b) return unview(a) < unview(b) end,
    __le = function(a, b) return unview(a) <= unview(b) end,
}
-- the value type of the declared overlay `name`
local function value_type(name, index)
    local VALUE = typeof(("struct { const %s _bms_value; }"):format(name))
    VALUE_INDEX[tonumber(VALUE)] = index
    ffi.metatype(VALUE, VALUE_METATABLE)
    return VALUE
end
-- a value of `VALUE`, copied from the `size` bytes at `address`
local function make_value(VALUE, size, address)
    local value = VALUE()
    copy(value, address, size)
    return value
end

-- query rows' entities are values
declare(entity_value.declarations)
local ENTITY = value_type(entity_value.name, entity_value.index)
local ENTITY_SIZE = sizeof(ENTITY)

-- the path of the field `name` (then `payload_name`, for options) of a value at `parent`
local function field_path(parent, name, payload_name)
    local path = child_path(parent, name)
    if payload_name then
        path = child_path(path, payload_name)
    end
    return path
end

-- a view of a field of `view`'s value: `offset` from it, at `path`, `root_path` if the view is a component (most are:
-- known when the getter is made, no table lookup)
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

local VIEWS = {}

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
            if field.wide then
                getters[key] = function(_, address) return tonumber(cast(P, address)[key]) end
            else
                getters[key] = function(_, address) return cast(P, address)[key] end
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
                local wide = payload.wide
                getters[key] = function(_, address)
                    local option = cast(P, address)[key]
                    if option.tag == NONE then return nil end
                    if wide then return tonumber(option.Some._0) end
                    return option.Some._0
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
    declare(declarations)
    view_type(description)
end

-- a view of the overlay `name` from the header at `header_address`
local function new_view(name, header_address)
    local header = cast(HEADER_PTR, header_address)
    return VIEWS[name](header.structural, header.context, header.address, header.changed_tick, header.entity,
        header.component, header.this_run, header.offset, header.path)
end

-- what Rust makes of a cdata argument (`view_reference_at` in view.rs): a view as `1, entity low bits, entity high bits,
-- component, path names..` (Rust makes its reference, none is made here), a value as `2, its reference`, else nothing
local function argument(value)
    if type(value) ~= "cdata" then
        return
    end
    local ctype = tonumber(typeof(value))
    if IS_VIEW[ctype] then
        local entity = value._bms_entity
        return 1, tonumber(entity % 4294967296ULL), tonumber(entity / 4294967296ULL), value._bms_component,
            unpack(PATH_NAMES[value._bms_path])
    end
    if VALUE_INDEX[ctype] then
        return 2, reference_of_value(value)
    end
end

-- query cursors, see cursor.rs: read only, but for `pos`, the next row
ffi.cdef [[
typedef struct bms_cursor_cell { uintptr_t address; uintptr_t changed_tick; uint32_t component; uint32_t kind; }
    bms_cursor_cell;
typedef struct bms_cursor {
    const uint32_t len; const uint32_t width; uint32_t pos; const uint32_t this_run; const uint64_t structural;
    const uint64_t context; const uint64_t *entity_bits; const uint8_t *entities; const bms_cursor_cell *cells;
} bms_cursor;
]]
if sizeof("bms_cursor") ~= cursor_sizes[1] or sizeof("bms_cursor_cell") ~= cursor_sizes[2] then
    error("the layouts of BMS query cursors differ between Rust and LuaJIT")
end
local CURSOR = typeof("bms_cursor *")

-- a component of a row: a view (cells of kind 1), a reference (kind 2, components without an overlay), nil (absent)
local function cell(state, cursor, entity_bits, index, column)
    local cell = cursor.cells[index]
    local kind = cell.kind
    if kind == 1 then
        local view = state.ctors[column](cursor.structural, cursor.context, cell.address, cell.changed_tick,
            entity_bits, cell.component, cursor.this_run, 0, 0)
        return view
    elseif kind == 2 then
        local reference = cursor_reference(state.id, index)
        return reference
    end
    return nil
end

-- the function returning the next row of a cursor of `width` columns (one per width, generated so a row is returned
-- without a table): `entity, column 1, .., column width`, nil after the last
local ROWS = {}
local function rows(width)
    local next_row = ROWS[width]
    if next_row then
        return next_row
    end
    local columns = { "" }
    for column = 1, width do
        columns[column + 1] = ("cell(state, cursor, entity_bits, base + %d, %d)"):format(column - 1, column)
    end
    next_row = load(([[
        local cell, istype, error, make_value, CURSOR, ENTITY, ENTITY_SIZE = ...
        return function(state)
            local cursor = state.cursor
            if not istype(CURSOR, cursor) then
                error("not a query cursor")
            end
            local i = cursor.pos
            if i >= cursor.len then
                return nil
            end
            cursor.pos = i + 1
            local entity_bits = cursor.entity_bits[i]
            local base = i * %d
            local entity = make_value(ENTITY, ENTITY_SIZE, cursor.entities + i * ENTITY_SIZE)
            return entity%s
        end
    ]]):format(width, concat(columns, ", ")), "=bms_query_rows")(cell, istype, error, make_value, CURSOR, ENTITY,
        ENTITY_SIZE)
    ROWS[width] = next_row
    return next_row
end

-- `query:iter()` on LuaJIT: the query's rows made in Lua from one snapshot
local function iter(query)
    local address, id, names = query_cursor(query)
    local cursor = ffi.gc(cast(CURSOR, address), function() free_cursor(id) end)
    local ctors = {}
    for column = 1, #names do
        if names[column] then
            ctors[column] = VIEWS[names[column]]
        end
    end
    local next_row = rows(cursor.width)
    return next_row, { cursor = cursor, id = id, ctors = ctors }, nil
end

return {
    define = define,
    new_view = new_view,
    argument = argument,
    -- registered functions replaced in Lua, by type (`LUA_IMPLEMENTATIONS` in view.rs) and name
    lua_implementations = { ScriptQueryBuilder = { iter = iter } },
}
