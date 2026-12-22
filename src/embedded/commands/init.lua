--- What people can type after a slash.
---
--- A handler gets the rest of the line and returns text to show briefly, or nil after opening a
--- page. `act` does the work and raises the world's own words when it says no.

local page = require('page')
local util = require('util')

local M = {}

--- An error whose text is meant for the player, not a fault in this file
local function refuse(why)
    error({say = why}, 0)
end

local function act(name, args)
    local result, why = tools.act(name, args)
    if why then
        refuse(why)
    end
    return result
end

local function trim(text)
    return (text:gsub("^%s+", ""):gsub("%s+$", ""))
end

local function need(text, usage)
    text = trim(text)
    if text == "" then
        refuse("Usage: " .. usage)
    end
    return text
end

--- Split "a <word> b" in two at the first match
local function split(args, separator, usage)
    local from, to = args:find(separator)
    if not from then
        refuse("Usage: " .. usage)
    end
    return need(args:sub(1, from - 1), usage), need(args:sub(to + 1), usage)
end

local function written(text)
    return string.format("%s\n  (written by %s)", text.text, text.by)
end

local function show_place(place)
    local lines = {}
    local function add(...)
        table.insert(lines, string.format(...))
    end
    if place.owner then
        add("This is %s's.\n", place.owner)
    end
    if place.vibe then
        add("Vibe: %s\n", place.vibe.text)
    end
    if place.description then
        add("%s\n", written(place.description))
    end
    if place.hint then
        add("Nobody has described your room yet. /describe here: <what it looks like>\n")
    end
    if #place.things > 0 then
        add("Things: %s", table.concat(place.things, ", "))
    end
    if #place.you_hold > 0 then
        add("You hold: %s", table.concat(place.you_hold, ", "))
    end
    for _, person in ipairs(place.people) do
        local whose = person.agent_of and string.format(", %s's agent", person.agent_of) or ""
        add("%s%s is here%s", person.name, whose, person.awake and "" or ", asleep")
    end
    local exits = {}
    for direction, room in pairs(place.exits) do
        table.insert(exits, string.format("  %s -> %s", direction, room))
    end
    table.sort(exits)
    add("\nExits:\n%s", #exits > 0 and table.concat(exits, "\n") or "  none")
    -- "At", so that a room called "help" is not taken for that page
    page.show("At " .. place.room, table.concat(lines, "\n"))
end

local function show_events(title, events, nothing)
    if #events == 0 then
        return nothing
    end
    local lines = {}
    for _, event in ipairs(events) do
        local message = screen.as_message(event)
        local text = message.content
        if event.kind == "say" then
            text = string.format("%s: %s", event.by, event.text)
        elseif event.kind == "letter" then
            text = string.format("A letter from %s:\n  %s\n", event.by, event.text)
        end
        table.insert(lines, string.format("%s, %s: %s", util.format_time(event.at), event.room, text))
    end
    page.show(title, table.concat(lines, "\n"))
end

local HELP = [[
Just type to talk to everyone in the room.

Looking:
  /look [thing]             Look around, or at one thing
  /news                     Letters, visits, and what you missed
  /history [n]              Recent talk here
  /rooms                    Every room there is

Going:
  /go <exit or place>       Through an exit, to a room, or to someone's home
  /home                     Your own room

Things:
  /make <name>: <description>
  /box <name>: <description>   Something that holds things
  /take, /drop, /destroy <thing>
  /give <thing> to <name>
  /put <thing> in <thing>
  /offer <thing>            Let visitors take it. /keep <thing> undoes that

Building, in your own room or where you are a builder:
  /describe <thing>: <text>, or /describe here: <text>
  /rename <thing>: <new name>, or /rename here: <new name>
  /vibe <words>             The mood
  /door <direction> <place> Make a door. /close <direction> removes it
  /builder <name>           Let someone build here. /unbuilder <name> undoes that

People:
  /write <name>: <text>     Leave a letter, even if they are away

/help room, /help fun, /help str, /help inspect: more on those.   /quit to leave.
]]

local function change_named(field, usage)
    return function(args)
        local thing, text = split(args, ":", usage)
        local change = {[field] = text}
        if thing ~= "here" then
            change.thing = thing
        end
        act("change", change)
        return "Done."
    end
end

local function with_thing(action, usage, reply)
    return function(args)
        local thing = need(args, usage)
        act(action, {thing = thing})
        return string.format(reply, thing)
    end
end

local function set_takeable(takeable, usage, reply)
    return function(args)
        local thing = need(args, usage)
        act("change", {thing = thing, takeable = takeable})
        return string.format(reply, thing)
    end
end

local function set_builder(allowed, usage, reply)
    return function(args)
        local who = need(args, usage)
        act("builder", {who = who, allowed = allowed})
        return string.format(reply, who)
    end
end

local function make(container, usage)
    return function(args)
        local name, description = args:match("^([^:]*):(.*)$")
        local made = act("make", {
            name = need(name or args, usage),
            description = trim(description or ""),
            container = container,
        })
        return "Made: " .. made.name
    end
end

local function go(to)
    show_place(act("move", {to = to}))
end

local handlers
handlers = {
    look = function(args)
        local thing = trim(args)
        if thing == "" then
            return show_place(act("look"))
        end
        local seen = act("examine", {thing = thing})
        local lines = {seen.description and written(seen.description) or "You see nothing special yet."}
        if seen.owner then
            table.insert(lines, string.format("It is %s's.", seen.owner))
        end
        if seen.contains then
            local inside = #seen.contains > 0 and table.concat(seen.contains, ", ") or "nothing"
            table.insert(lines, "Inside: " .. inside)
        end
        page.show("Look: " .. seen.name, table.concat(lines, "\n\n"))
    end,
    news = function()
        local news = act("news")
        local reply = show_events("News", news.events, "Nothing new.")
        return news.more and "There is more: /news again" or reply
    end,
    history = function(args)
        local limit = math.max(1, math.floor(tonumber(trim(args)) or 20))
        return show_events("History", act("recent", {limit = limit}).events, "Nothing has happened here yet.")
    end,
    rooms = function()
        local lines = {}
        for _, room in ipairs(act("rooms").rooms) do
            table.insert(lines, room.vibe and string.format("%s (%s)", room.name, room.vibe.text) or room.name)
        end
        page.show("Rooms", table.concat(lines, "\n"))
    end,
    go = function(args)
        go(need(args, "/go <exit or place>"))
    end,
    home = function()
        go("home")
    end,
    make = make(false, "/make <name>: <description>"),
    box = make(true, "/box <name>: <description>"),
    take = with_thing("take", "/take <thing>", "Taken: %s"),
    drop = with_thing("drop", "/drop <thing>", "Put down: %s"),
    destroy = with_thing("destroy", "/destroy <thing>", "Destroyed: %s"),
    give = function(args)
        local thing, to = split(args, "%s+to%s+", "/give <thing> to <name>")
        act("give", {thing = thing, to = to})
        return string.format("Given to %s: %s", to, thing)
    end,
    put = function(args)
        local thing, into = split(args, "%s+in%s+", "/put <thing> in <thing>")
        act("put", {thing = thing, into = into})
        return string.format("In %s: %s", into, thing)
    end,
    offer = set_takeable(true, "/offer <thing>", "Visitors may take: %s"),
    keep = set_takeable(false, "/keep <thing>", "Visitors may not take: %s"),
    describe = change_named("description", "/describe <thing or here>: <text>"),
    rename = change_named("name", "/rename <thing or here>: <new name>"),
    vibe = function(args)
        act("change", {vibe = trim(args)})
        return "Vibe set: " .. trim(args)
    end,
    door = function(args)
        local direction, to = split(args, "%s+", "/door <direction> <place>")
        act("door", {direction = direction, to = to})
        return string.format("A door: %s", direction)
    end,
    close = function(args)
        act("door", {direction = need(args, "/close <direction>")})
        return "Closed."
    end,
    builder = set_builder(true, "/builder <name>", "%s may build here."),
    unbuilder = set_builder(false, "/unbuilder <name>", "%s may no longer build here."),
    found = function(args)
        local name = need(args, "/found <name>")
        act("found", {name = name})
        return "Founded: " .. name
    end,
    write = function(args)
        local to, text = split(args, ":", "/write <name>: <text>")
        act("write", {to = to, text = text})
        return "Your letter to " .. to .. " is waiting for them."
    end,
    help = function(args)
        local topic = trim(args)
        if topic == "" then
            page.show("Help", HELP)
            return
        end
        local content, why = require('help').help(topic)
        if not content then
            refuse(why)
        end
        page.show("Help: " .. topic, content)
    end,
}
handlers.l = handlers.look
handlers.join = handlers.go

--- Run a command. Returns {text, mode}, as Rust expects.
function M.dispatch(name, args)
    local handler = handlers[name]
    if not handler then
        return {text = "Unknown command: /" .. name .. ". Try /help", mode = "notification"}
    end
    local ok, result = pcall(handler, args or "")
    if ok then
        return {text = result or "", mode = "notification"}
    elseif type(result) == "table" and result.say then
        return {text = result.say, mode = "notification"}
    end
    tools.log_error("command failed: /" .. name .. ": " .. tostring(result))
    return {text = "Something broke in /" .. name .. ". It is our fault and it is logged.", mode = "notification"}
end

--- Every command's name, sorted
function M.list()
    local names = {}
    for name in pairs(handlers) do
        table.insert(names, name)
    end
    table.sort(names)
    return names
end

--- Add a command, for operators' own scripts
function M.register(name, handler)
    handlers[name] = handler
end

return M
