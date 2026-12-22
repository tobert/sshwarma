--- commands/history.lua - View recent chat

local page = require('page')
local fun = require('fun')
local util = require('util')

local M = {}

--------------------------------------------------------------------------------
-- /history [n] - View recent chat messages
--------------------------------------------------------------------------------

function M.history(args)
    local trimmed = args:match("^%s*(.-)%s*$")

    -- Parse limit
    local limit = 20
    if trimmed ~= "" then
        local n = tonumber(trimmed)
        if n then
            limit = math.max(1, math.min(100, n))
        end
    end

    local messages = tools.history(limit)

    if #messages == 0 then
        page.show("History", "No messages in history.")
        return {}
    end

    local lines = {string.format("Last %d messages:\n\n", #messages)}

    fun.iter(messages):each(function(_, msg)
        local author = msg.author or "unknown"
        local content = msg.content or ""
        local time_str = util.format_time(msg.timestamp)

        -- Truncate long messages and collapse newlines
        local preview = util.truncate(content, 60):gsub("\r?\n", " ")

        table.insert(lines, string.format("%s (%s): %s\n", author, time_str, preview))
    end)

    page.show("History", table.concat(lines))
    return {}
end

return M
