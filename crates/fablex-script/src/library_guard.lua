-- Loaded by library_guard.rs with one argument: charge(elements) counts moved table elements.
local charge = ...
local error, getmetatable, rawget, select = error, getmetatable, rawget, select
local tonumber, type = tonumber, type
local collectgarbage, setmetatable = collectgarbage, setmetatable
local string, table = string, table
local insert, move, remove, rep = table.insert, table.move, table.remove, string.rep
-- Below this many elements a call is not worth counting.
local FREE = 64

-- The whole number that the library would read `value` as, or nil.
local function whole(value)
    if type(value) == "string" then
        value = tonumber(value)
    end
    if type(value) == "number" and value % 1 == 0 then
        return value
    end
end

function table.insert(...)
    local count = select("#", ...)
    local list, pos, value = ...
    if type(list) ~= "table" or count < 2 or count > 3 then
        return insert(...)
    end
    if count == 2 then
        list[#list + 1] = pos
        return
    end
    pos = whole(pos)
    if not pos then
        return insert(...)
    end
    if getmetatable(list) == nil then
        local moved = #list - pos
        if moved > FREE then charge(moved) end
        return insert(list, pos, value)
    end
    local last = #list + 1
    if pos < 1 or pos > last then
        error("bad argument #2 to 'insert' (position out of bounds)", 2)
    end
    for i = last, pos + 1, -1 do list[i] = list[i - 1] end
    list[pos] = value
end

function table.remove(...)
    local count = select("#", ...)
    local list, pos = ...
    pos = whole(pos)
    if type(list) ~= "table" or (count > 1 and not pos) then
        return remove(...)
    end
    local size = #list
    pos = pos or size
    if getmetatable(list) == nil then
        if size - pos > FREE then charge(size - pos) end
        return remove(list, pos)
    end
    if pos ~= size and (pos < 1 or pos > size + 1) then
        error("bad argument #2 to 'remove' (position out of bounds)", 2)
    end
    local removed = list[pos]
    while pos < size do
        list[pos] = list[pos + 1]
        pos = pos + 1
    end
    list[pos] = nil
    return removed
end

function table.move(...)
    local _, first, last = ...
    first, last = whole(first), whole(last)
    if first and last and last - first > FREE then
        charge(last - first)
    end
    return move(...)
end

function string.rep(...)
    local text, count, separator = ...
    if text == "" and whole(count) and (separator == nil or separator == "") then
        return ""
    end
    return rep(...)
end

-- A full collection looks at everything the mod holds.
function _G.collectgarbage(...)
    local option = ...
    if option ~= "count" and option ~= "isrunning" then
        charge(collectgarbage("count") * 64 // 1)
    end
    return collectgarbage(...)
end

function _G.setmetatable(...)
    local _, meta = ...
    if type(meta) == "table" and rawget(meta, "__gc") ~= nil then
        error("__gc is not available to mods. Use a <close> variable to clean up.", 2)
    end
    return setmetatable(...)
end
