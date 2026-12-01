-- LuaJIT views of components (view.rs) and query cursors (cursor.rs). Loaded once per Lua state with the private FFI
-- library; returns `define`, `new_view`, `argument`, `c_function` and `lua_implementations`.
--
-- Hot paths (field reads and writes of views whose epochs hold, query rows) are FFI loads and stores only: no C
-- function, no FFI call (the JIT assumes those write any memory, so it can't keep the epochs out of loops), so loops
-- over views compile to plain loads and stores. Functions with a C thunk (math) are FFI calls over pointers, see
-- `c_function`. Everything else goes through references.
local ffi, resolve_address, structural_address, context_address, header_size, target_size, view_to_reference,
    paranoid, value_reference, entity_value, query_cursor, cursor_reference, free_cursor, cursor_sizes,
    overlay_function, overlay_value_index = ...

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

-- what Rust makes the reference of a view from: `entity low bits, entity high bits, component, path names..`
local function describe_view(view)
    local entity = view._bms_entity
    return tonumber(entity % 4294967296ULL), tonumber(entity / 4294967296ULL), view._bms_component,
        unpack(PATH_NAMES[view._bms_path])
end

-- the reference a view stands for
local function reference_of(view)
    return view_to_reference(describe_view(view))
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
-- hide methods). Rust reads them from their bytes and the type's index (`value_type_index` in view.rs): arguments
-- while the call runs (see `argument`), anything else through the reference to a copy, made by `value_reference`
local VALUE_INDEX = {}
-- mutable values (see `mutable_type`): the overlay name of each type and of references to it, their value type
-- indexes found by name when first needed
local MUTABLE_NAME = {}
local ADDRESS, BYTES_AT = typeof("uintptr_t"), typeof("const void *")
-- the value type index of a value or mutable value, nil for anything else
local function value_index(ctype)
    local index = VALUE_INDEX[ctype]
    if index == nil and MUTABLE_NAME[ctype] then
        index = overlay_value_index(MUTABLE_NAME[ctype])
        if index == nil then
            error(("a %s has no Rust type with this overlay"):format(MUTABLE_NAME[ctype]), 3)
        end
        VALUE_INDEX[ctype] = index
    end
    return index
end
-- the type index and address of a value
local function describe_value(value)
    return value_index(tonumber(typeof(value))), tonumber(cast(ADDRESS, cast(BYTES_AT, value)))
end
local function reference_of_value(value)
    local reference = value_reference(describe_value(value))
    return reference
end

-- what Rust takes for a view or a value (the reference it stands for), else the value itself
local function unview(value)
    if type(value) == "cdata" then
        local ctype = tonumber(typeof(value))
        if IS_VIEW[ctype] then
            return reference_of(value)
        elseif value_index(ctype) then
            return reference_of_value(value)
        end
    end
    return value
end

-- whether `__eq` applies to `value`, as in plain Lua (LuaJIT calls a cdata's `__eq` against anything, `nil` too)
local function has_identity(value)
    local kind = type(value)
    return kind == "cdata" or kind == "userdata" or kind == "table"
end

-- the overlay names of views, values and mutable values, by ctype
local NAME_OF = {}
local function name_of(value)
    if type(value) == "cdata" then
        return NAME_OF[tonumber(typeof(value))]
    end
end

-- the registered function `key` of the overlay `name` (see `c_function`), false if it has none
local FUNCTIONS = {}
local function function_of(name, key)
    local functions = FUNCTIONS[name]
    if functions == nil then
        functions = {}
        FUNCTIONS[name] = functions
    end
    local found = functions[key]
    if found == nil then
        found = type(key) == "string" and overlay_function(name, key) or false
        functions[key] = found
    end
    return found
end

-- a binary operator: the function `name` of the left operand's type, else `reflected` of the right one's (as
-- references dispatch them), else `slow` on the references they stand for
local function binary(name, reflected, slow)
    return function(a, b)
        local receiver, other, type_name, function_name = a, b, name_of(a), name
        if type_name == nil then
            receiver, other, type_name, function_name = b, a, name_of(b), reflected
        end
        local operator = type_name and function_of(type_name, function_name)
        if operator then
            local result = operator(receiver, other)
            return result
        end
        local result = slow(unview(a), unview(b))
        return result
    end
end

-- adds the operators of views and values to `metatable`: their types' functions, or those of the references they
-- stand for
local function with_operators(metatable)
    metatable.__tostring = function(a) return tostring(unview(a)) end
    metatable.__eq = function(a, b)
        if not (has_identity(a) and has_identity(b)) then
            return false
        end
        return unview(a) == unview(b)
    end
    metatable.__lt = function(a, b) return unview(a) < unview(b) end
    metatable.__le = function(a, b) return unview(a) <= unview(b) end
    metatable.__add = binary("add", "add", function(a, b) return a + b end)
    metatable.__sub = binary("sub", "rsub", function(a, b) return a - b end)
    metatable.__mul = binary("mul", "mul", function(a, b) return a * b end)
    metatable.__div = binary("div", "rdiv", function(a, b) return a / b end)
    metatable.__mod = binary("rem", "rrem", function(a, b) return a % b end)
    metatable.__pow = binary("pow", "rpow", function(a, b) return a ^ b end)
    metatable.__unm = function(a)
        local negation = function_of(name_of(a), "neg")
        if negation then
            local result = negation(a)
            return result
        end
        return -unview(a)
    end
    metatable.__len = function(a) return #unview(a) end
    return metatable
end

local VALUE_METATABLE = with_operators({
    __index = function(value, key) return reference_of_value(value)[key] end,
    __newindex = function() error("a value can't be changed, assign a new one", 2) end,
})
-- the value type of the declared overlay `name`
local function value_type(name, index)
    local VALUE = typeof(("struct { const %s _bms_value; }"):format(name))
    VALUE_INDEX[tonumber(VALUE)] = index
    NAME_OF[tonumber(VALUE)] = name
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
-- known when the getter is made, without the path lookups which double the cost of `t.translation.x` in loops)
local function sub_view(VIEW, view, offset, root_path, name, payload_name)
    local path = root_path
    if view._bms_path ~= 0 then
        path = field_path(view._bms_path, name, payload_name)
    end
    -- not a tail call (here and in the metamethods): the JIT can't return from one through a metamethod's frame
    local child = VIEW(view._bms_structural, view._bms_context, view._bms_address, view._bms_changed_tick,
        view._bms_entity, view._bms_component, view._bms_this_run, view._bms_offset + offset, path)
    return child
end

local VIEWS = {}

-- mutable values: copies of an overlay type `T` itself, i.e. made by C calls (`c_function`) like `a + b` of two
-- vectors, and the references to their struct fields LuaJIT makes (`T &`). Their fields are read and written as they
-- are; Rust reads them from their bytes like values
local MUTABLE = {}
local function mutable_type(name)
    local T = typeof(name)
    MUTABLE[name] = T
    for _, ctype in ipairs({ T, typeof(name .. " &") }) do
        MUTABLE_NAME[tonumber(ctype)] = name
        NAME_OF[tonumber(ctype)] = name
    end
    ffi.metatype(T, with_operators({
        __index = function(value, key)
            local method = function_of(name, key)
            if method then
                return method
            end
            local member = reference_of_value(value)[key]
            return member
        end,
        __newindex = function(_, key)
            error(("a %s has no field `%s`"):format(name, tostring(key)), 2)
        end,
    }))
end

local array_view_type

-- the view type of a struct overlay, see `describe` in view.rs, and its mutable value type
local function view_type(description)
    local name = description.name
    if VIEWS[name] then
        return VIEWS[name]
    end
    mutable_type(name)
    local VIEW = typeof(VIEW_STRUCT)
    VIEWS[name] = VIEW
    IS_VIEW[tonumber(VIEW)] = true
    NAME_OF[tonumber(VIEW)] = name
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
                    local to = cast(BYTES, address) + offset
                    -- `c.data = c.data` copies nothing
                    if to ~= cast(BYTES, from) then
                        copy(to, from, size)
                    end
                end
            end
        elseif field.kind == "array" then
            local SUB, ARRAY = array_view_type(field.type), typeof(field.type.name .. " *")
            local offset, size, capacity = offsetof(name, key), sizeof(field.type.name), field.type.capacity
            local scalar_items = field.type.item.kind == "scalar"
            local root_path = field_path(0, key)
            getters[key] = function(view)
                local child = sub_view(SUB, view, offset, root_path, key)
                return child
            end
            -- copies another view of the same array, or a Lua list of numbers; anything else writes through references
            setters[key] = function(address, value)
                local to = cast(BYTES, address) + offset
                if istype(SUB, value) then
                    local from = cast(BYTES, (target(value, false)))
                    if to ~= from then
                        copy(to, from, size)
                    end
                    return
                end
                if not (scalar_items and type(value) == "table") then
                    return false
                end
                local len = #value
                if len > capacity then
                    return false
                end
                for i = 1, len do
                    if type(value[i]) ~= "number" then
                        return false
                    end
                end
                local array = cast(ARRAY, to)
                for i = 1, len do
                    array.items[i - 1] = value[i]
                end
                array.len = len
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
        local method = function_of(name, key)
        if method then
            return method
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
    ffi.metatype(VIEW, with_operators(metatable))
    return VIEW
end

-- the view type of an array of a schema'd component: `#a`, `a[i]` (nil past the length), `a[i] = v` within the length
-- or appending (`a[#a + 1] = v`) up to the capacity; struct items are views, anything else goes through references
function array_view_type(description)
    local name, capacity, item = description.name, description.capacity, description.item
    if VIEWS[name] then
        return VIEWS[name]
    end
    local VIEW = typeof(VIEW_STRUCT)
    VIEWS[name] = VIEW
    IS_VIEW[tonumber(VIEW)] = true
    NAME_OF[tonumber(VIEW)] = name
    local P = typeof(name .. " *")
    local get_item, item_kind
    if item.kind == "scalar" then
        get_item = function(_, address, index)
            local value = cast(P, address).items[index]
            if type(value) == "cdata" then return tonumber(value) end
            return value
        end
        local first = ffi.new(name).items[0]
        item_kind = type(first) == "boolean" and "boolean" or "number"
    elseif item.kind == "struct" then
        local SUB = view_type(item.type)
        local base, size = offsetof(name, "items"), sizeof(item.type.name)
        get_item = function(view, _, index)
            local child = sub_view(SUB, view, base + index * size, nil, "_" .. index)
            return child
        end
    end

    local metatable = {}
    metatable.__index = function(view, key)
        if get_item ~= nil and type(key) == "number" then
            local address = target(view, false)
            if key >= 1 and key <= cast(P, address).len and key % 1 == 0 then
                local value = get_item(view, address, key - 1)
                return value
            end
            return nil
        end
        return reference_of(view)[key]
    end
    metatable.__newindex = function(view, key, value)
        if item_kind ~= nil and type(key) == "number" and type(value) == item_kind then
            local address, changed_tick, this_run = target(view, true)
            local array = cast(P, address)
            local len = array.len
            if changed_tick ~= 0 and key >= 1 and key <= len + 1 and key <= capacity and key % 1 == 0 then
                array.items[key - 1] = value
                if key > len then
                    array.len = key
                end
                cast(TICK, changed_tick)[0] = this_run
                return
            end
        end
        -- errors past the capacity, like any other write it can't do
        reference_of(view)[key] = unview(value)
    end
    with_operators(metatable)
    metatable.__len = function(view)
        local len = cast(P, (target(view, false))).len
        return len
    end
    ffi.metatype(VIEW, metatable)
    return VIEW
end

-- declares the C types of an overlay or schema (each once) and builds its view and mutable value types
local function define(declarations, description)
    declare(declarations)
    if description.size and sizeof(description.name) ~= description.size then
        error(("the C layout of `%s` differs from Rust's"):format(description.name))
    end
    view_type(description)
end

-- C calls: a function's C thunk (`CThunk` in bevy_mod_scripting_bindings) takes a pointer per argument and one to its
-- result, so LuaJIT calls it without a C function: `int32_t call(const void **arguments, void *out)`
ffi.cdef [[ typedef struct bms_either { uint32_t right; const void *value; } bms_either; ]]
local CALL = typeof("int32_t (*)(const void **, void *)")
local POINTERS = typeof("const void *[?]")
local EITHER = typeof("bms_either[1]")
local C_DONE, C_NIL = 0, 1

-- what makes the pointer a C call takes for an argument of `ctype` (`{ name, scalar }`): from a number or boolean for
-- scalars, from a view, value or mutable value of the type for overlays; nil for anything else (the slow call takes it).
-- `copied`: overlays are copied first, so they can't alias the argument the function changes
local function pointer_maker(ctype, copied)
    local name = ctype.name
    if ctype.scalar then
        local slot = ffi.new(name .. "[1]")
        local kind = name == "bool" and "boolean" or "number"
        return function(value)
            if type(value) ~= kind then
                return nil
            end
            slot[0] = value
            return slot
        end
    end
    local slot, size = copied and ffi.new(name .. "[1]"), sizeof(name)
    return function(value)
        if name_of(value) ~= name then
            return nil
        end
        local pointer
        if IS_VIEW[tonumber(typeof(value))] then
            pointer = cast(BYTES_AT, (target(value, false)))
        else
            -- a mutable value is the type itself, a value holds it first
            pointer = cast(BYTES_AT, value)
        end
        if slot then
            copy(slot, pointer, size)
            return slot
        end
        return pointer
    end
end

-- what makes the pointer for an argument the function changes: a mutable value or a writable view of the type, whose
-- row is then marked changed
local function changed_pointer_maker(ctype)
    local name = ctype.name
    return function(value)
        local ctype_id = tonumber(typeof(value))
        if name_of(value) ~= name then
            return nil
        elseif IS_VIEW[ctype_id] then
            local address, changed_tick, this_run = target(value, true)
            if changed_tick == 0 then
                return nil
            end
            cast(TICK, changed_tick)[0] = this_run
            return cast(BYTES_AT, address)
        elseif MUTABLE_NAME[ctype_id] then
            return cast(BYTES_AT, value)
        end
        return nil
    end
end

-- what makes the pointer for an argument of `argument` (`{ kind, type, other }`, `CType` in Rust)
local function argument_maker(argument, copied)
    if argument.kind == "mut" then
        return changed_pointer_maker(argument.type)
    end
    local make = pointer_maker(argument.type, copied)
    if argument.kind ~= "either" then
        return make
    end
    local make_other, either = pointer_maker(argument.other, copied), EITHER()
    return function(value)
        local pointer = make(value)
        if pointer then
            either[0].right = 0
        else
            pointer = make_other(value)
            if not pointer then
                return nil
            end
            either[0].right = 1
        end
        either[0].value = pointer
        return either
    end
end

-- the most arguments a C call takes from Lua: the arguments are unpacked into locals, the JIT can't compile recursion
-- over varargs or varargs of a trace starting in the function
local MAX_ARGUMENTS = 8

-- a function calling the C thunk at `address` with `arguments` and `result` (`{ kind, type, other }`), or the function
-- `slow` when an argument has no pointer or the thunk fails (to get its error)
local function c_function(slow, address, arguments, result)
    local call = cast(CALL, address)
    local count = #arguments
    if count > MAX_ARGUMENTS then
        return slow
    end
    local copied = false
    for _, argument in ipairs(arguments) do
        copied = copied or argument.kind == "mut"
    end
    local makers = {}
    for i, argument in ipairs(arguments) do
        makers[i] = argument_maker(argument, copied)
    end
    local pointers = POINTERS(count + 1)
    -- where the result goes and how it's read: a new mutable value, a scalar slot, or nothing
    local new_out, read = function() end, function() end
    if result.kind ~= "nothing" then
        local ctype = result.type
        if ctype.scalar then
            local slot = ffi.new(ctype.name .. "[1]")
            new_out = function() return slot end
            read = function(out)
                local value = out[0]
                if type(value) == "cdata" then return tonumber(value) end
                return value
            end
        else
            new_out = MUTABLE[ctype.name]
            read = function(out) return out end
        end
    end
    -- writes the pointer to argument `i`, false if it has none
    local function put(i, value)
        if i > count then
            return true
        end
        local pointer = makers[i](value)
        if not pointer then
            return false
        end
        pointers[i - 1] = pointer
        return true
    end
    return function(...)
        local a1, a2, a3, a4, a5, a6, a7, a8 = ...
        if select("#", ...) == count and put(1, a1) and put(2, a2) and put(3, a3) and put(4, a4)
            and put(5, a5) and put(6, a6) and put(7, a7) and put(8, a8) then
            local out = new_out()
            local status = call(pointers, out)
            if status == C_DONE then
                local value = read(out)
                return value
            elseif status == C_NIL then
                return nil
            end
        end
        return slow(...)
    end
end

-- a view of the overlay `name` from the header at `header_address`
local function new_view(name, header_address)
    local header = cast(HEADER_PTR, header_address)
    return VIEWS[name](header.structural, header.context, header.address, header.changed_tick, header.entity,
        header.component, header.this_run, header.offset, header.path)
end

-- what Rust makes of a cdata argument (`view_reference_at` in view.rs): a view as `1, entity low bits, entity high bits,
-- component, path names..`, a value as `2, type index, address` (Rust reads it while the call runs), a mutable value as
-- `3, type index, address` (also written back after the call), else nothing: no reference is made in Lua
local function argument(value)
    if type(value) ~= "cdata" then
        return
    end
    local ctype = tonumber(typeof(value))
    if IS_VIEW[ctype] then
        return 1, describe_view(value)
    end
    if MUTABLE_NAME[ctype] then
        return 3, describe_value(value)
    end
    if VALUE_INDEX[ctype] then
        return 2, describe_value(value)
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

-- the cells of a row from `column` on
local function cells(state, cursor, entity_bits, base, column, width)
    if column > width then
        return
    end
    return cell(state, cursor, entity_bits, base + column - 1, column),
        cells(state, cursor, entity_bits, base, column + 1, width)
end

-- the next row of a cursor: `entity, column 1, .., column width`, nil after the last
local function next_row(state)
    local cursor = state.cursor
    if not istype(CURSOR, cursor) then
        error("not a query cursor")
    end
    local i = cursor.pos
    if i >= cursor.len then
        return nil
    end
    cursor.pos = i + 1
    local width = cursor.width
    local entity = make_value(ENTITY, ENTITY_SIZE, cursor.entities + i * ENTITY_SIZE)
    return entity, cells(state, cursor, cursor.entity_bits[i], i * width, 1, width)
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
    return next_row, { cursor = cursor, id = id, ctors = ctors }, nil
end

return {
    define = define,
    new_view = new_view,
    argument = argument,
    c_function = c_function,
    -- registered functions replaced in Lua, by type (`LUA_IMPLEMENTATIONS` in view.rs) and name
    lua_implementations = { ScriptQueryBuilder = { iter = iter } },
}
