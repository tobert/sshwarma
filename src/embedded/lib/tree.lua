--- tree.lua - Turn flat rows into a nested tree
---
--- Copyright (c) 2025 Andrew Tobey
--- MIT License (see LICENSE)

local fun = require('fun')

local M = {}

--- Nest rows under their parents, keeping the given order at every level.
--- A row whose parent is not in the list becomes a root, so a limited query never hides it.
--- @param rows table Array of rows with `id` and optional `parent_row_id`
--- @return table Array of root rows; a row with replies has a `children` array
function M.build(rows)
    -- Copies, so the caller's rows stay as they were
    local nodes = fun.iter(rows):map(function(row)
        return table.clone(row)
    end):totable()

    local by_id = {}
    for _, node in ipairs(nodes) do
        by_id[node.id] = node
    end

    local roots = {}
    for _, node in ipairs(nodes) do
        local parent = node.parent_row_id and by_id[node.parent_row_id]
        if parent then
            parent.children = parent.children or {}
            table.insert(parent.children, node)
        else
            table.insert(roots, node)
        end
    end
    return roots
end

return M
