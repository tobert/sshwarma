-- Someone who can be in the world. A person answers for themselves; an agent has a person who answers for it.
CREATE TABLE actors (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE,
    person_id TEXT REFERENCES actors(id),     -- NULL for a person
    is_admin INTEGER NOT NULL DEFAULT 0,
    home_id TEXT NOT NULL UNIQUE REFERENCES rooms(id) DEFERRABLE INITIALLY DEFERRED,
    place_id TEXT NOT NULL REFERENCES rooms(id) DEFERRABLE INITIALLY DEFERRED,
    arrived_seq INTEGER NOT NULL DEFAULT 0,   -- last event before they came to this place
    news_seq INTEGER NOT NULL DEFAULT 0,      -- last event their news covered
    created_at INTEGER NOT NULL
);

CREATE TABLE ssh_keys (
    fingerprint TEXT PRIMARY KEY,             -- SHA256:..., one owner per key
    actor_id TEXT NOT NULL REFERENCES actors(id),
    public_key TEXT NOT NULL,
    comment TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX ssh_keys_actor ON ssh_keys(actor_id);

CREATE TABLE rooms (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE,
    owner_id TEXT REFERENCES actors(id) DEFERRABLE INITIALLY DEFERRED,  -- NULL: shared, admins look after it
    description TEXT NOT NULL DEFAULT '',
    described_by TEXT REFERENCES actors(id) DEFERRABLE INITIALLY DEFERRED,
    vibe TEXT NOT NULL DEFAULT '',
    vibe_by TEXT REFERENCES actors(id) DEFERRABLE INITIALLY DEFERRED,
    created_at INTEGER NOT NULL
);

CREATE TABLE builders (
    room_id TEXT NOT NULL REFERENCES rooms(id),
    actor_id TEXT NOT NULL REFERENCES actors(id),
    PRIMARY KEY (room_id, actor_id)
);

CREATE TABLE exits (
    room_id TEXT NOT NULL REFERENCES rooms(id),
    direction TEXT NOT NULL COLLATE NOCASE,
    to_id TEXT NOT NULL REFERENCES rooms(id),
    PRIMARY KEY (room_id, direction)
);

CREATE TABLE things (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL COLLATE NOCASE,
    description TEXT NOT NULL DEFAULT '',
    described_by TEXT REFERENCES actors(id),
    room_id TEXT REFERENCES rooms(id),
    holder_id TEXT REFERENCES actors(id),
    container_id TEXT REFERENCES things(id),
    owner_id TEXT REFERENCES actors(id),      -- NULL: the village's
    made_by TEXT REFERENCES actors(id),
    is_container INTEGER NOT NULL DEFAULT 0,
    takeable INTEGER NOT NULL DEFAULT 0,
    props TEXT NOT NULL DEFAULT '{}',
    created_at INTEGER NOT NULL,
    CHECK ((room_id IS NOT NULL) + (holder_id IS NOT NULL) + (container_id IS NOT NULL) = 1)
);
CREATE INDEX things_room ON things(room_id);
CREATE INDEX things_holder ON things(holder_id);
CREATE INDEX things_container ON things(container_id);

-- Everything that happens, in order. Chat is the 'say' events of a room.
CREATE TABLE events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    at INTEGER NOT NULL,
    room_id TEXT NOT NULL REFERENCES rooms(id),
    actor_id TEXT NOT NULL REFERENCES actors(id),
    kind TEXT NOT NULL,
    text TEXT NOT NULL DEFAULT '',
    to_id TEXT REFERENCES actors(id)          -- who a letter or gift is for
);
CREATE INDEX events_room ON events(room_id, seq);
CREATE INDEX events_to ON events(to_id, seq);
