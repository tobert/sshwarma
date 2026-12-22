# sshwarma - Coding Agent Context

A small shared text world for friends and their agents, over SSH (port 2222). `docs/design/village.md` is the design and
says what is being built next. Agents (MCP over SSH) and the world model are not built yet.

## Architecture Overview

```
SSH (russh:2222) ──► handler ──► ops ──► World (memory) + SQLite
                        │
                Lua Runtime (mlua/Luau), one per session
                - Screen rendering, input, slash commands
```

SSH keys are the only login. `sshwarma-admin` adds people and keys (`src/db/keys.rs`).
Lua here is ours, for the terminal. Players do not get to run code on the server.

## Source Layout

```
src/
├── ssh/           # SSH handler, screen refresh, input
├── db/            # SQLite: agents, keys, buffers, rows, rooms
├── lua/           # LuaRuntime, tools API, dirty tracking, hot reload
├── ui/            # RenderBuffer, DrawContext (Rust side)
├── embedded/      # Lua source (see below)
├── bin/           # sshwarma-admin, sshtest
├── main.rs        # Entry point
├── state.rs       # SharedState
└── ops.rs         # Operations on the world, shared by every interface
tests/ssh.rs       # Real SSH clients against a real server
```

### Embedded Lua (`src/embedded/`)

```
embedded/
├── init.lua       # Module loader, searcher
├── screen.lua     # Main render loop, on_tick, display_width
├── ui/
│   ├── bars.lua   # Bar definitions, layout
│   ├── layout.lua # 1-indexed row computation
│   ├── input.lua  # Input buffer state
│   ├── mode.lua   # Vim-style normal/insert modes
│   ├── pages.lua  # Page navigation (chat, help, etc.)
│   └── scroll.lua # Scroll state management
├── lib/
│   ├── fun.lua    # luafun - functional programming
│   ├── str.lua    # String utilities
│   ├── inspect.lua # Pretty printing
│   └── help.lua   # Help system
└── commands/      # Slash command handlers
```

## Development Guidelines

### Lua Style

**Use luafun for iteration** — it's bundled and idiomatic:
```lua
local fun = require 'fun'

-- Prefer this
fun.iter(items):filter(pred):map(transform):totable()

-- Over this
local result = {}
for _, item in ipairs(items) do
    if pred(item) then table.insert(result, transform(item)) end
end
```

See `/help fun` in-app or `src/embedded/help/fun.md` for full reference.

**Luau module loading**: Modules must be preloaded in `LuaRuntime::new()`:
```rust
// BOTH steps required:
modules.insert("foo".to_string(), FOO_MODULE);  // for get_embedded_module
let chunk = lua.load(FOO_MODULE).set_name("embedded:lib/foo.lua").eval::<Table>()?;
loaded.set("foo", chunk)?;  // for require()
```

**Multiple return values**: Wrap in parens to capture only first:
```lua
-- GOOD: gsub returns (result, count)
table.insert(lines, (chunk:gsub("%s+$", "")))
```

### Rust Style

- `anyhow::Result` for all fallible operations, propagate with `?`
- Add context with `.context()` for debugging
- Rich types over primitives (newtypes for IDs)
- Comments explain "why", not "what"

**Async/blocking**: Wrap blocking locks in async contexts:
```rust
// GOOD: block_in_place prevents panics on blocking writes
let world = tokio::task::block_in_place(|| self.state.world.blocking_write());
```

### Version Control

**Commit workflow:**
1. Run `cargo test` before committing
2. **Always** stage files by explicit path
3. Review with `git diff --staged`
4. Commit with Co-Authored-By attribution

Use `git -C /path/to/repo` for precision.

**History philosophy:**
- Each commit on main is permanent - treat it that way
- Fix commits are good commits - they document the journey
- When something breaks, create a new fix commit
- Reserve `--amend` for typos caught immediately, before any other work

### Testing

```bash
cargo test                    # All tests
cargo test lua::              # Specific module
cargo test --test ssh           # Real SSH clients playing in the terminal
```

## Tools API (Lua)

Everything our Lua can ask of Rust is in `tools.*`, defined in `src/lua/tools.rs`:

| Category | Functions |
|----------|-----------|
| State | `look`, `who`, `status`, `exits`, `vibe`, `session`, `rooms`, `current_user`, `history` |
| World | `join`, `leave`, `go`, `create`, `dig`, `set_vibe` |
| Input | `input`, `set_input`, `set_cursor_pos` |
| Display | `mark_dirty`, `display_width`, `notify`, `clear_notifications` |
| Logging | `log_info`, `log_warn`, `log_error`, `log_debug` |

## Key Patterns

### Adding a Slash Command

1. Create handler in `src/embedded/commands/mycommand.lua`
2. Register in `src/embedded/commands/init.lua`
3. Add help in `src/embedded/help/mycommand.md`

### Adding a Lua API Function

1. Add in `src/lua/tools.rs`:
```rust
let my_fn = lua.create_function(|_, ()| Ok("result"))?;
tools.set("my_func", my_fn)?;
```

## Configuration

| Variable | Default | Description |
|----------|---------|-------------|
| `SSHWARMA_LISTEN_ADDR` | `0.0.0.0:2222` | SSH listen address |
| `SSHWARMA_DB` | XDG data dir | SQLite path |

## Dependencies

- **russh** — SSH server
- **mlua** — Lua (Luau flavor)
- **rusqlite** — SQLite
- **tokio** — Async runtime

## Attribution

```
🤖 Claude <claude@anthropic.com>
💎 Gemini <gemini@google.com>
```
