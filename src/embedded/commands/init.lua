-- commands/init.lua - Main command dispatcher for sshwarma
--
-- Provides a Lua-based command handler that maps slash commands to
-- appropriate handlers. Commands are grouped into submodules:
--   - commands.nav:     Moving and looking (rooms, join, leave, go, exits, look, who)
--   - commands.room:    Rooms (create, vibe, portal)
--   - commands.history: Recent chat
--
-- Commands that display content use page.show() directly. Commands returning
-- quick feedback use: {text = "...", mode = "notification"}

local fun = require('fun')

local M = {}

-- ============================================================================
-- Load submodules
-- ============================================================================

-- Navigation commands (rooms, join, leave, go, exits, look, who)
local nav = require("commands.nav")

-- Room management commands (create, vibe, portal)
local room = require("commands.room")

-- Recent chat
local history = require("commands.history")

-- ============================================================================
-- System commands (inline implementations)
-- ============================================================================

local function cmd_help(args)
    local page = require('page')

    -- Check if a topic was provided
    local topic = args and args:match("%S+")

    if topic then
        -- Topic help: delegate to help module
        local help_lib = require('help')
        local content, err = help_lib.help(topic)
        if err or not content then
            return {
                text = err or ("No help found for: " .. topic),
                mode = "notification"
            }
        end
        page.show("Help: " .. topic, content)
        return {}
    end

    -- General command help
    local help_text = [[
Navigation:
  /rooms              List rooms
  /join <room>        Enter a room
  /leave              Return to lobby
  /create <name>      New room
  /go <direction>     Navigate via exit
  /exits              List exits from room

Looking:
  /look               Room summary
  /who                Who's online
  /history [n]        Recent messages

Building:
  /vibe [text]        Set/view room vibe
  /portal <dir> <room>  Create exit to another room

Communication:
  <text>              Say to room

Help Topics:
  /help fun           Luafun functional programming
  /help str           String utilities
  /help inspect       Table pretty-printing
  /help room          Room navigation, vibes

/quit to disconnect
]]

    page.show("Help", help_text)
    return {}
end

local function cmd_quit(args)
    local page = require('page')
    page.show("Quit", "Goodbye!")
    return {}
end

local function cmd_clear(args)
    -- Clear is typically handled by the terminal layer
    -- Return empty response to signal success without visible output
    return {
        text = "",
        mode = "notification"
    }
end

-- ============================================================================
-- Handler dispatch table
-- ============================================================================

local handlers = {
    -- Navigation (from commands.nav)
    ["rooms"]   = nav.rooms,
    ["join"]    = nav.join,
    ["leave"]   = nav.leave,
    ["go"]      = nav.go,
    ["exits"]   = nav.exits,
    ["look"]    = nav.look,
    ["who"]     = nav.who,

    -- Room management (from commands.room)
    ["create"]  = room.create,
    ["vibe"]    = room.vibe,
    ["portal"]  = room.portal,

    -- History (from commands.history)
    ["history"] = history.history,

    -- System (inline)
    ["help"]  = cmd_help,
    ["quit"]  = cmd_quit,
    ["clear"] = cmd_clear,
}

-- ============================================================================
-- Public API
-- ============================================================================

--- Dispatch a command by name
--- @param name string The command name (without leading slash)
--- @param args string The arguments string (may be empty)
--- @return table Action table with {text, mode, title?}
function M.dispatch(name, args)
    -- Check built-in handlers first
    local handler = handlers[name]
    if handler then
        local ok, result = pcall(handler, args or "")
        if ok then
            -- Ensure result has required fields
            result.text = result.text or ""
            result.mode = result.mode or "notification"
            return result
        else
            -- Handler threw an error
            return {
                text = "Error in /" .. name .. ": " .. tostring(result),
                mode = "notification"
            }
        end
    end

    return {
        text = "Unknown command: /" .. name,
        mode = "notification"
    }
end

--- Check if a command exists
--- @param name string The command name
--- @return boolean
function M.exists(name)
    return handlers[name] ~= nil
end

--- Get list of all command names
--- @return table Array of command names (sorted)
function M.list()
    local names = fun.iter(handlers):map(function(k, _) return k end):totable()
    table.sort(names)
    return names
end

--- Register a new command handler
--- Used by submodules to extend the command set
--- @param name string The command name
--- @param handler function The handler function
function M.register(name, handler)
    handlers[name] = handler
end

--- Unregister a command handler
--- @param name string The command name
function M.unregister(name)
    handlers[name] = nil
end

return M
