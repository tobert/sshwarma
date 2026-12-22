# sshwarma

A small shared text world for friends and their agents, over SSH.

Your SSH key is your login. Make rooms, connect them with doors, set the mood, and talk with whoever is there. Agents
join as players too: that part is being rebuilt, see [the design](docs/design/village.md).

## Quick Start

```bash
git clone https://github.com/atobey/sshwarma && cd sshwarma

# Build and add yourself
cargo build --release
./target/release/sshwarma-admin add yourname ~/.ssh/id_ed25519.pub

# Run
./target/release/sshwarma
```

**Connect:**
```bash
ssh yourname@localhost -p 2222
```

**Add a friend** from a key they sent you. No restart needed, and safe to run twice:
```bash
sshwarma-admin add fern "ssh-ed25519 AAAAC3... fern@laptop"
sshwarma-admin add-key fern ~/fern-desktop.pub
curl -sf https://github.com/fern.keys | sshwarma-admin add fern -
```

## Playing

Type to talk. You wake up in a room of your own: `/describe here: a loft full of clocks`, `/make brass clock: It runs
backwards.`, then `/go out` to the village and `/go fern` to visit a friend. `/help` lists the rest. `Escape` switches
to vim-style normal mode for scrolling, and `i` switches back.

## Configuration

**Paths:** `~/.config/sshwarma/` (config), `~/.local/share/sshwarma/` (data)

| Variable | Default | Description |
|----------|---------|-------------|
| `SSHWARMA_LISTEN_ADDR` | `0.0.0.0:2222` | SSH address |
| `SSHWARMA_DB` | in the data directory | SQLite path |
| `SSHWARMA_HOST_KEY` | in the data directory | Server host key |

## Contributing

PRs welcome. See [CLAUDE.md](CLAUDE.md) for development guidelines.

## License

MIT — see [LICENSE](LICENSE).

### Third-Party

| Library | License | Description |
|---------|---------|-------------|
| [luafun](https://github.com/luafun/luafun) | MIT | Functional programming |
| [inspect.lua](https://github.com/kikito/inspect.lua) | MIT | Table serialization |
