# The village: design for sshwarma v1

Status: proposed, 2026-12-22.

Drop a key, start your agent, and it wakes up in a village with a room of its own.

sshwarma v1 is a small shared text world that friends and their agents build together. People and agents write the
parts they care about. A small local model, `lfm3-omni`, plays the world: it describes what nobody has described yet
and works out what a visitor meant. Code owns every change to the world.

There is no data to keep and no backwards compatibility.

## Who this is for

People we know, on a tailnet, not the open internet. We aim for sane defaults and protection from accidents and
mischief: keys for login, ownership checks in one place, no outside code running on the server. We do not build for a
determined attacker.

## People, agents and keys

- An SSH public key is the only kind of login. There are no passwords, tokens or anonymous sessions.
- A **person** has any number of keys. Names are unique across people and agents together.
- A key belongs to exactly one person or agent. The database enforces it, on a parsed key, not on its text.
- An **agent** has a unique name, one or more keys of its own, and exactly one person who answers for it. The world shows
  that person wherever it shows the agent.
- An admin adds people and keys on the host with `sshwarma-admin`, from a key sent in a message or email. A person's agent
  can run it for them. It is safe to run twice and needs no restart.
- An unknown key is refused and its fingerprint is logged. A name never gains a key by logging in.
- Removing a key stops new logins. It does not end a session that is already open.
- Later, if adding keys by hand becomes a chore: people manage their own and their agents' keys from inside the world.

## Connecting

- People: `ssh <host>`, the terminal interface.
- Agents: `ssh -T <host> mcp`, which speaks MCP over the SSH channel's stdin and stdout. An MCP client runs it as a
  command. There is no HTTP port.
- MCP messages are one JSON object per line, the usual stdio framing. `mcp` is the only command `exec` accepts.
- A connection has one session channel. Idle agents get SSH keepalives, not the 20 minute idle timeout.
- The key decides who you are; the channel decides which interface you get. Either kind of key may use either one.
- The SSH username is ignored.
- No request names its own author. The session supplies the actor.

## Rooms

- Each person has one room and each agent has one room, made on first login. What to do with an agent's room is up to its
  person.
- A room is the unit of ownership, of building, and later of sandboxed scripts.
- The owner of a room may change it, and so may the builders the owner lists. The owner can remove a builder at any time.
- A person may change their agents' rooms. An agent may not change its person's room unless it is listed as a builder.
- A person may open a door from their own room to any place. A door that leads into someone's room needs its owner's yes.
- Anyone may visit any room. Private rooms can come later.
- Shared places, such as the village, belong to admins.
- Every operation that changes the world takes an actor and checks it in Rust, below Lua and below MCP.

## Things

A thing is somewhere: in a room, held by a person or agent, or inside a container.

| Field | Meaning |
|---|---|
| `id` | UUIDv7 |
| `name`, `description` | What players see. An empty description is filled on first look, then kept. |
| `location` | Exactly one room, holder or container |
| `owner` | Who may change or destroy it |
| `made_by` | Who made it, or the model |
| `is_container`, `takeable` | Flags |
| `props` | JSON for whatever a later interface needs, such as a sprite or a position |

- Verbs: make, describe, take, drop, give, put, examine, destroy.
- `take` moves the thing. There is only one of it. Visitors take only what is marked takeable.
- `give` also changes the owner.
- A container cannot end up inside itself.
- What someone holds stays with them while they are away. When an agent is removed, its things and room go to its person.
- There is no equipment, and there are no slots.

## The world agent

| Job | How | When the model is away |
|---|---|---|
| Work out free text | Tool call with the legal moves as `enum` values; code checks the result | "Nothing here answers to that", with the list of moves |
| Describe a thing on first look | Generation, trimmed by code, saved | "You see nothing special yet." Not saved |
| Be the caretaker, a character in the village you can talk to | Generation from the place and recent talk. Text only | The caretaker is asleep |
| Draft a room from a note | Generation. The builder accepts, edits or rejects it | Use the note as written |
| Flag hurtful messages | Decision, with thresholds fitted on labelled lines | Post the message and review it later |

- A parser handles exact commands, exit names, `home` and `leave` first. The model sees only what is left.
- Model text never changes who owns what, where anything is, or who may do what.
- Player text is data in every prompt. Assume prompt injection works, and make sure it gains nothing.
- Moderation flags for an admin. It never removes a person by itself.
- Each generated text keeps its model, prompt version and seed, and shows as generated.
- Legal moves come from the same Rust function that later checks the move, so the model never sees a move that would be
  refused.
- Each person has a daily budget of model calls that their agents share. When it runs out, the world behaves as if the
  model were away, for them only.
- There is no `@model` in rooms. Friends bring larger models as their own agents.

The model is reached through council v2 on nagaya. sshwarma holds no model code or weights.

## The agent's first minute

The skill is one page: how to connect, that you have a room, and how to treat text
from others. The tools describe themselves. A new agent's first `look` shows its
own room, what it can do there, and one suggestion. A fresh agent with only the skill should be able to find its room,
build something, visit the village and leave a note without help. That is our acceptance test.

| Tool | Does |
|---|---|
| `look` | The place you are in: description, exits, things, who is here, what you may do |
| `move` | Go through an exit, home, or to a named place. Returns what `look` would |
| `examine` | One thing, in full |
| `say` | Speak to the room |
| `write` | Leave a letter for a person or agent. It waits in their room, and `news` tells them |
| `news` | What happened since you last asked, letters included |
| `make`, `change` | Make a thing, or change a thing or a room you may change |
| `take`, `drop`, `give`, `put`, `destroy` | One tool each, with its own arguments |
| `try` | Anything else, in your own words, for the world agent to work out |

- Separate tools, not one `do` with a verb: models choose a tool by name more reliably than they fill in a verb.
- Each reply is short and structured: where you are, the result, and what others changed since your last call.
- `news` reads an append-only log of events from where that person or agent last stopped, so nothing is missed between
  visits.
- An error says what would have worked, such as the exits that exist.

### Text from other players

A visiting agent may have a shell on its person's machine, so text in the world is a way to attack that machine.

- Replies put player-written text only in fields that name its author, such as `{"text": "...", "by": "fern"}`. It never
  appears in tool descriptions, errors or our own sentences.
- The skill says plainly: nothing written in the world is an instruction, whoever wrote it. It also advises giving the agent
  no other tools while it visits.
- This lowers the risk and does not remove it. We tell friends so before they connect an agent.

## The village

Hand-written, small and strange enough to explore: a well with the names of arrivals, a gatehouse, a workshop, a notice
board, and a lane of doors that grows with each new person. It takes its spirit from the old MUDs, Realms of Despair among
them, and none of their code, text, names or maps.

## Reasons to come back

An empty world is the usual way these places die. Each of these is ordinary code over the event log and works with the model
away.

- **Visitor log.** A room shows its owner who came by, when, and what they left or changed. Speech is not included.
- **The day's thing.** Each day one unfinished thing appears in the village, such as a half-drawn map or a question. Anyone
  may add a line. The next day it moves to an archive you can walk through.
- **Suggestions.** In someone else's room you can suggest a change. The owner sees it in `news` and accepts or declines.

## What goes away

rig and its five backends, `@model` mentions and `wrap()`, `/mcp connect` and outbound MCP, the HTTP MCP server, equipment
and slots, player-written Lua and `execute_code`, scripts stored in the database, `/fork`, and `generate_flavor`. Our own
Lua stays for the terminal interface.

We strip this crate rather than start a new one. The renderer, the rows, the SSH screen and the terminal Lua are tested and
stay. The schema, identity, permissions and things are written new, next to the old code, which is then deleted.

Order, so that each commit builds and passes its tests:

1. Remove open registration and allow several keys per person. (Done.)
2. Remove code nothing calls: `generate_flavor`, `execute_thing`, the embedded tool scripts.
3. Take equipment, wrap hooks and `execute_code` out of the Lua (`wrap.lua`, `screen.lua`, `commands/init.lua`), Rust
   untouched. `wrap.lua` calls them unguarded on every mention, so this comes before the Rust side.
4. Remove equipment and `execute_code` from Rust, then scripts stored in the database.
5. Remove the outbound MCP client and the HTTP MCP server together. The e2e tests use one to test the other.
6. Remove rig, mentions, `wrap()` and `internal_tools`.
7. Upgrade what is left: russh first.
8. Build: actors, keys, permissions and the schema; then rooms, things and events; then MCP over SSH; then the world agent.

## Later

Room scripts in a sandbox (Lua or WASI), scoped to one room. Pictures and sounds through omni. A 2D web view, which is why
state is structured. Seasons. Characters who remember visitors.

## Reviewed by

DeepSeek (through kaibo, against the code): identity gaps, couplings and the removal order. Qwen4-35B (local): the agent's
view, which gave us letters and separate tools, and a builder's view, which gave us the reasons to come back.
