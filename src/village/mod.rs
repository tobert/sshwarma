//! The world: who is in it, the rooms, the things and what happened.
//!
//! SQLite is the only copy. Every change names the actor making it, and is checked here, below
//! both the terminal and MCP. Nothing above this module decides who may do what.
//!
//! An operation either happens completely, with its event, or not at all.

mod founding;
mod keys;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use anyhow::{anyhow, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction, TransactionBehavior};
use serde::Serialize;

pub use keys::{fingerprint, parse_public_keys, Account, KeyInfo, KeysAdded};

/// The last of these numbers to use the older tables was 106
const SCHEMA_VERSION: i32 = 201;
const SCHEMA: &str = include_str!("schema.sql");

/// Where everyone's front door leads
pub const GREEN: &str = "the green";
/// Has a door to every home
pub const LANE: &str = "the lane";

const MAX_NAME: usize = 80;
const MAX_TEXT: usize = 4000;
/// Things one actor may own, so a looping agent cannot fill the world
const MAX_OWNED: i64 = 500;
/// Events one call returns
const MAX_EVENTS: usize = 50;

/// Which events are news to an actor: ?1 is the last one they were told, ?2 their id, ?3 their
/// home, ?4 where they are and ?5 the last event before they came there. Talk in someone's home
/// is not reported to them unless they were there for it.
const IS_NEWS: &str = "e.seq > ?1 AND e.actor_id != ?2 AND (
    e.to_id = ?2
    OR (e.kind != 'letter' AND e.room_id = ?3 AND e.kind != 'say')
    OR (e.kind != 'letter' AND e.room_id = ?4 AND e.seq > ?5)
)";

/// Why the world said no, in words meant for the player. Any other error is a fault of ours.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal(pub String);

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refusal {}

macro_rules! refuse {
    ($($arg:tt)*) => { return Err(anyhow::Error::new($crate::village::Refusal(format!($($arg)*)))) };
}

/// Someone in the world. Get one from `Village`, never from what a client claims.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    pub id: String,
    pub name: String,
    /// The person who answers for this agent. None for a person.
    pub person_id: Option<String>,
    pub is_admin: bool,
    pub home_id: String,
    pub place_id: String,
    arrived_seq: i64,
    news_seq: i64,
}

/// Text a player wrote, with who wrote it
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Written {
    pub text: String,
    pub by: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ActorView {
    pub name: String,
    /// The person who answers for them, if this is an agent
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_of: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThingView {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<Written>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    pub takeable: bool,
    /// What is inside, if it can hold things
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contains: Option<Vec<String>>,
    pub you_may_change_it: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Place {
    #[serde(skip)]
    pub room_id: String,
    pub room: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<Written>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vibe: Option<Written>,
    /// Direction to room name
    pub exits: BTreeMap<String, String>,
    pub things: Vec<String>,
    /// Everyone whose body is here, whether or not they are connected
    #[serde(skip)]
    pub present: Vec<Present>,
    pub you_hold: Vec<String>,
    pub you_may_change_it: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Present {
    pub id: String,
    pub view: ActorView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Event {
    pub seq: i64,
    /// Unix milliseconds
    pub at: i64,
    pub room: String,
    pub kind: String,
    pub by: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct News {
    pub events: Vec<Event>,
    /// Ask again for the rest
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RoomInfo {
    pub name: String,
    pub owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vibe: Option<Written>,
}

/// Fields to change. None leaves a field as it is.
#[derive(Debug, Clone, Default)]
pub struct Change<'a> {
    pub name: Option<&'a str>,
    pub description: Option<&'a str>,
    /// Rooms only
    pub vibe: Option<&'a str>,
    /// Things only
    pub takeable: Option<bool>,
}

pub struct Village {
    conn: Mutex<Connection>,
}

struct Thing {
    id: String,
    name: String,
    description: String,
    described_by: Option<String>,
    room_id: Option<String>,
    holder_id: Option<String>,
    container_id: Option<String>,
    owner_id: Option<String>,
    is_container: bool,
    takeable: bool,
}

struct Room {
    id: String,
    name: String,
    owner_id: Option<String>,
    description: String,
    described_by: Option<String>,
    vibe: String,
    vibe_by: Option<String>,
}

impl Village {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let conn =
            Connection::open(path).with_context(|| format!("failed to open {}", path.display()))?;
        // sshwarma-admin writes while the server runs
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Self::with_connection(conn)
    }

    pub fn in_memory() -> Result<Self> {
        Self::with_connection(Connection::open_in_memory()?)
    }

    fn with_connection(mut conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", true)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        match tx.query_row("PRAGMA user_version", [], |row| row.get(0))? {
            SCHEMA_VERSION => {}
            0 => {
                tx.execute_batch(SCHEMA)
                    .context("failed to create schema")?;
                tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
                founding::found(&tx).context("failed to found the village")?;
            }
            old => anyhow::bail!(
                "database has schema version {old}, this build needs {SCHEMA_VERSION}, and there \
                 are no migrations yet: move the old file away to start a new world"
            ),
        }
        tx.commit()?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn conn(&self) -> Result<MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| anyhow!("database lock poisoned"))
    }

    /// Run `f` with the actor as they are now. Its changes are kept only if it succeeds.
    fn act<T>(&self, id: &str, f: impl FnOnce(&Transaction, &Actor) -> Result<T>) -> Result<T> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let actor = actor_by_id(&tx, id)?;
        let result = f(&tx, &actor)?;
        tx.commit()?;
        Ok(result)
    }

    /// Look at the world as this actor, changing nothing
    fn see<T>(&self, id: &str, f: impl FnOnce(&Transaction, &Actor) -> Result<T>) -> Result<T> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let actor = actor_by_id(&tx, id)?;
        f(&tx, &actor)
    }

    pub fn actor(&self, id: &str) -> Result<Actor> {
        actor_by_id(&*self.conn()?, id)
    }

    // --- Seeing ---

    pub fn look(&self, id: &str) -> Result<Place> {
        self.see(id, place)
    }

    pub fn examine(&self, id: &str, thing: &str) -> Result<ThingView> {
        self.see(id, |tx, me| {
            let thing = reachable(tx, me, thing)?;
            view(tx, me, &thing)
        })
    }

    pub fn rooms(&self) -> Result<Vec<RoomInfo>> {
        let conn = self.conn()?;
        let mut query = conn.prepare(
            "SELECT r.name, a.name, r.vibe, coalesce(v.name, 'the village')
             FROM rooms r LEFT JOIN actors a ON a.id = r.owner_id
             LEFT JOIN actors v ON v.id = r.vibe_by
             ORDER BY r.owner_id IS NOT NULL, r.name",
        )?;
        let rooms = query.query_map([], |row| {
            Ok(RoomInfo {
                name: row.get(0)?,
                owner: row.get(1)?,
                vibe: match row.get::<_, String>(2)? {
                    text if text.is_empty() => None,
                    text => Some(Written {
                        text,
                        by: row.get(3)?,
                    }),
                },
            })
        })?;
        Ok(rooms.collect::<rusqlite::Result<_>>()?)
    }

    /// The latest talk and happenings where this actor is, oldest first
    pub fn recent(&self, id: &str, limit: usize) -> Result<Vec<Event>> {
        self.see(id, |tx, me| {
            let mut events = events(
                tx,
                "e.room_id = ?1 AND e.kind != 'letter' ORDER BY e.seq DESC LIMIT ?2",
                params![me.place_id, limit as i64],
            )?;
            events.reverse();
            Ok(events)
        })
    }

    /// What concerns this actor since they last asked: letters and gifts, what others did in
    /// their home, and what happened around them since they came to where they are.
    pub fn news(&self, id: &str) -> Result<News> {
        self.act(id, |tx, me| {
            let mut events = events(
                tx,
                &format!("{IS_NEWS} ORDER BY e.seq LIMIT ?6"),
                params![
                    me.news_seq,
                    me.id,
                    me.home_id,
                    me.place_id,
                    me.arrived_seq,
                    MAX_EVENTS as i64 + 1
                ],
            )?;
            let more = events.len() > MAX_EVENTS;
            events.truncate(MAX_EVENTS);
            let seen = match events.last() {
                Some(last) if more => last.seq,
                _ => last_seq(tx)?,
            };
            tx.execute(
                "UPDATE actors SET news_seq = ?2 WHERE id = ?1",
                params![me.id, seen],
            )?;
            Ok(News { events, more })
        })
    }

    /// How many letters, gifts and visits home wait in this actor's news. It leaves out what
    /// happens around them, which a terminal shows anyway.
    pub fn unread(&self, id: &str) -> Result<i64> {
        self.count_news(id, "AND (e.to_id = ?2 OR e.room_id != ?4)")
    }

    /// How many events `news` has to tell this actor
    pub fn waiting(&self, id: &str) -> Result<i64> {
        self.count_news(id, "")
    }

    fn count_news(&self, id: &str, only: &str) -> Result<i64> {
        self.see(id, |tx, me| {
            Ok(tx.query_row(
                &format!("SELECT count(*) FROM events e WHERE {IS_NEWS} {only}"),
                params![me.news_seq, me.id, me.home_id, me.place_id, me.arrived_seq],
                |row| row.get(0),
            )?)
        })
    }

    // --- Moving and talking ---

    /// Go through an exit, `home`, to someone's home by their name, or to a room by its name
    pub fn go(&self, id: &str, to: &str) -> Result<Place> {
        self.act(id, |tx, me| {
            let to = clean("where to go", to, MAX_NAME)?;
            let target = destination(tx, me, &to)?;
            if target == me.place_id {
                return place(tx, me);
            }
            record(tx, me, "leave", "", None)?;
            tx.execute(
                "UPDATE actors SET place_id = ?2, arrived_seq = ?3 WHERE id = ?1",
                params![me.id, target, last_seq(tx)?],
            )?;
            let me = actor_by_id(tx, &me.id)?;
            record(tx, &me, "arrive", "", None)?;
            place(tx, &me)
        })
    }

    pub fn say(&self, id: &str, text: &str) -> Result<()> {
        self.act(id, |tx, me| {
            record(tx, me, "say", &clean("what you say", text, MAX_TEXT)?, None)
        })
    }

    /// Leave a letter. It waits in the reader's news, wherever they are.
    pub fn write(&self, id: &str, to: &str, text: &str) -> Result<()> {
        self.act(id, |tx, me| {
            let to = actor_named(tx, to)?;
            if to.id == me.id {
                refuse!("letters are for others; to keep a note, make a thing");
            }
            record(
                tx,
                me,
                "letter",
                &clean("a letter", text, MAX_TEXT)?,
                Some(&to),
            )
        })
    }

    // --- Things ---

    /// Make a thing. It appears in the room if this actor may change it, and otherwise in hand.
    pub fn make(
        &self,
        id: &str,
        name: &str,
        description: &str,
        is_container: bool,
        takeable: bool,
    ) -> Result<ThingView> {
        self.act(id, |tx, me| {
            let name = clean("a name", name, MAX_NAME)?;
            let description = clean_or_empty("a description", description, MAX_TEXT)?;
            let owned: i64 = tx.query_row(
                "SELECT count(*) FROM things WHERE owner_id = ?1",
                params![me.id],
                |row| row.get(0),
            )?;
            if owned >= MAX_OWNED {
                refuse!("you own {owned} things already; destroy some first");
            }
            let here = room(tx, &me.place_id)?;
            let in_room = may_change_room(tx, me, &here)?;
            let thing_id = new_id();
            tx.execute(
                "INSERT INTO things (id, name, description, described_by, room_id, holder_id,
                     owner_id, made_by, is_container, takeable, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8, ?9, ?10)",
                params![
                    thing_id,
                    name,
                    description,
                    (!description.is_empty()).then_some(&me.id),
                    in_room.then_some(&me.place_id),
                    (!in_room).then_some(&me.id),
                    me.id,
                    is_container,
                    takeable,
                    now_ms()
                ],
            )?;
            record(tx, me, "make", &name, None)?;
            view(tx, me, &thing_by_id(tx, &thing_id)?)
        })
    }

    pub fn change_thing(&self, id: &str, thing: &str, change: &Change) -> Result<ThingView> {
        self.act(id, |tx, me| {
            let thing = reachable(tx, me, thing)?;
            if !may_change_thing(tx, me, &thing)? {
                refuse!("only its owner can change that");
            }
            if change.vibe.is_some() {
                refuse!("only rooms have a vibe");
            }
            if let Some(name) = change.name {
                let name = clean("a name", name, MAX_NAME)?;
                tx.execute(
                    "UPDATE things SET name = ?2 WHERE id = ?1",
                    params![thing.id, name],
                )?;
            }
            if let Some(text) = change.description {
                let text = clean_or_empty("a description", text, MAX_TEXT)?;
                tx.execute(
                    "UPDATE things SET description = ?2, described_by = ?3 WHERE id = ?1",
                    params![thing.id, text, me.id],
                )?;
            }
            if let Some(takeable) = change.takeable {
                tx.execute(
                    "UPDATE things SET takeable = ?2 WHERE id = ?1",
                    params![thing.id, takeable],
                )?;
            }
            let thing = thing_by_id(tx, &thing.id)?;
            record(tx, me, "change", &thing.name, None)?;
            view(tx, me, &thing)
        })
    }

    pub fn take(&self, id: &str, thing: &str) -> Result<()> {
        self.act(id, |tx, me| {
            let thing = reachable(tx, me, thing)?;
            if thing.holder_id.as_ref() == Some(&me.id) {
                refuse!("you already have that");
            }
            let allowed = thing.takeable
                || may_change_thing(tx, me, &thing)?
                || held_by(tx, &thing)?.as_ref() == Some(&me.id)
                // An owner may clear their room. A builder may not empty it.
                || answers_for(tx, me, room(tx, &me.place_id)?.owner_id.as_deref())?;
            if !allowed {
                refuse!("that is not for taking");
            }
            place_thing(tx, &thing, Spot::Held(&me.id))?;
            record(tx, me, "take", &thing.name, None)
        })
    }

    pub fn drop_thing(&self, id: &str, thing: &str) -> Result<()> {
        self.act(id, |tx, me| {
            let thing = in_hand(tx, me, thing)?;
            place_thing(tx, &thing, Spot::Room(&me.place_id))?;
            record(tx, me, "drop", &thing.name, None)
        })
    }

    /// Hand over a thing in your hands, and its ownership
    pub fn give(&self, id: &str, thing: &str, to: &str) -> Result<()> {
        self.act(id, |tx, me| {
            let thing = in_hand(tx, me, thing)?;
            if !may_change_thing(tx, me, &thing)? {
                refuse!("only its owner can give that away; you can drop it");
            }
            let to = actor_named(tx, to)?;
            if to.id == me.id {
                refuse!("you already have that");
            }
            if to.place_id != me.place_id {
                refuse!("they are not here");
            }
            place_thing(tx, &thing, Spot::Held(&to.id))?;
            tx.execute(
                "UPDATE things SET owner_id = ?2 WHERE id = ?1",
                params![thing.id, to.id],
            )?;
            record(tx, me, "give", &thing.name, Some(&to))
        })
    }

    pub fn put(&self, id: &str, thing: &str, into: &str) -> Result<()> {
        self.act(id, |tx, me| {
            let thing = in_hand(tx, me, thing)?;
            let into = reachable(tx, me, into)?;
            if !into.is_container {
                refuse!("that does not hold things");
            }
            if inside(tx, &into, &thing.id)? {
                refuse!("a thing cannot go inside itself");
            }
            place_thing(tx, &thing, Spot::Inside(&into.id))?;
            record(tx, me, "put", &thing.name, None)
        })
    }

    /// Destroy a thing. What was inside is left where it stood.
    pub fn destroy(&self, id: &str, thing: &str) -> Result<()> {
        self.act(id, |tx, me| {
            let thing = reachable(tx, me, thing)?;
            if !may_change_thing(tx, me, &thing)? {
                refuse!("only its owner can destroy that");
            }
            tx.execute(
                "UPDATE things SET room_id = ?2, holder_id = ?3, container_id = ?4
                 WHERE container_id = ?1",
                params![thing.id, thing.room_id, thing.holder_id, thing.container_id],
            )?;
            tx.execute("DELETE FROM things WHERE id = ?1", params![thing.id])?;
            record(tx, me, "destroy", &thing.name, None)
        })
    }

    // --- Building ---

    /// Change the room this actor is in
    pub fn change_room(&self, id: &str, change: &Change) -> Result<Place> {
        self.act(id, |tx, me| {
            let here = changeable_room(tx, me)?;
            if change.takeable.is_some() {
                refuse!("rooms cannot be taken");
            }
            if let Some(name) = change.name {
                let name = clean("a name", name, MAX_NAME)?;
                let taken = room_named(tx, &name)?.is_some_and(|other| other != here.id);
                if taken || name.eq_ignore_ascii_case("home") {
                    refuse!("there is already a room with that name");
                }
                tx.execute(
                    "UPDATE rooms SET name = ?2 WHERE id = ?1",
                    params![here.id, name],
                )?;
            }
            if let Some(text) = change.description {
                let text = clean_or_empty("a description", text, MAX_TEXT)?;
                tx.execute(
                    "UPDATE rooms SET description = ?2, described_by = ?3 WHERE id = ?1",
                    params![here.id, text, me.id],
                )?;
            }
            if let Some(vibe) = change.vibe {
                let vibe = clean_or_empty("a vibe", vibe, MAX_NAME)?;
                tx.execute(
                    "UPDATE rooms SET vibe = ?2, vibe_by = ?3 WHERE id = ?1",
                    params![here.id, vibe, me.id],
                )?;
            }
            record(tx, me, "change", "the room", None)?;
            place(tx, me)
        })
    }

    /// Make a door out of this room. A door into someone's room needs the right to change it.
    pub fn open_door(&self, id: &str, direction: &str, to: &str) -> Result<Place> {
        self.act(id, |tx, me| {
            let here = changeable_room(tx, me)?;
            let direction = clean("a direction", direction, MAX_NAME)?.to_lowercase();
            if direction == "home" {
                refuse!("home already leads to your own room");
            }
            let to = clean("a room", to, MAX_NAME)?;
            let target = room(tx, &destination(tx, me, &to)?)?;
            if target.owner_id.is_some() && !may_change_room(tx, me, &target)? {
                refuse!(
                    "a door into someone's room needs them to agree; ask to be a builder there"
                );
            }
            tx.execute(
                "INSERT INTO exits (room_id, direction, to_id) VALUES (?1, ?2, ?3)
                 ON CONFLICT (room_id, direction) DO UPDATE SET to_id = ?3",
                params![here.id, direction, target.id],
            )?;
            record(tx, me, "change", "a door", None)?;
            place(tx, me)
        })
    }

    pub fn close_door(&self, id: &str, direction: &str) -> Result<Place> {
        self.act(id, |tx, me| {
            let here = changeable_room(tx, me)?;
            let closed = tx.execute(
                "DELETE FROM exits WHERE room_id = ?1 AND direction = ?2",
                params![here.id, direction.trim()],
            )?;
            if closed == 0 {
                refuse!("there is no door that way");
            }
            record(tx, me, "change", "a door", None)?;
            place(tx, me)
        })
    }

    /// Let someone build in the room this actor is in, or stop letting them. Only an owner may.
    pub fn set_builder(&self, id: &str, who: &str, allowed: bool) -> Result<()> {
        self.act(id, |tx, me| {
            let here = room(tx, &me.place_id)?;
            if !answers_for(tx, me, here.owner_id.as_deref())? {
                refuse!("only the owner of a room chooses its builders");
            }
            let who = actor_named(tx, who)?;
            let sql = if allowed {
                "INSERT OR IGNORE INTO builders (room_id, actor_id) VALUES (?1, ?2)"
            } else {
                "DELETE FROM builders WHERE room_id = ?1 AND actor_id = ?2"
            };
            tx.execute(sql, params![here.id, who.id])?;
            Ok(())
        })
    }

    /// Add a shared room to the village. Admins only.
    pub fn found_room(&self, id: &str, name: &str) -> Result<()> {
        self.act(id, |tx, me| {
            if !me.is_admin {
                refuse!("only an admin can add rooms to the village; your home is yours to build");
            }
            let name = clean("a name", name, MAX_NAME)?;
            if room_named(tx, &name)?.is_some() || name.eq_ignore_ascii_case("home") {
                refuse!("there is already a room with that name");
            }
            insert_room(tx, &name, None, "")?;
            Ok(())
        })
    }
}

// --- Who may do what ---

/// Whether `me` answers for what `owner` owns: their own, their agents', or as an admin the
/// village's. An agent does not answer for its person.
fn answers_for(tx: &Connection, me: &Actor, owner: Option<&str>) -> Result<bool> {
    let Some(owner) = owner else {
        return Ok(me.is_admin);
    };
    Ok(owner == me.id || actor_by_id(tx, owner)?.person_id.as_ref() == Some(&me.id))
}

fn may_change_thing(tx: &Connection, me: &Actor, thing: &Thing) -> Result<bool> {
    answers_for(tx, me, thing.owner_id.as_deref())
}

fn may_change_room(tx: &Connection, me: &Actor, room: &Room) -> Result<bool> {
    if answers_for(tx, me, room.owner_id.as_deref())? {
        return Ok(true);
    }
    Ok(tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM builders WHERE room_id = ?1 AND actor_id = ?2)",
        params![room.id, me.id],
        |row| row.get(0),
    )?)
}

fn changeable_room(tx: &Connection, me: &Actor) -> Result<Room> {
    let here = room(tx, &me.place_id)?;
    if !may_change_room(tx, me, &here)? {
        refuse!("only its owner and their builders can change this room; go home to build");
    }
    Ok(here)
}

// --- Finding things and people ---

fn actor_from(row: &Row) -> rusqlite::Result<Actor> {
    Ok(Actor {
        id: row.get(0)?,
        name: row.get(1)?,
        person_id: row.get(2)?,
        is_admin: row.get(3)?,
        home_id: row.get(4)?,
        place_id: row.get(5)?,
        arrived_seq: row.get(6)?,
        news_seq: row.get(7)?,
    })
}

const ACTOR: &str = "SELECT id, name, person_id, is_admin, home_id, place_id, arrived_seq, news_seq
                     FROM actors";

fn actor_by_id(conn: &Connection, id: &str) -> Result<Actor> {
    conn.query_row(&format!("{ACTOR} WHERE id = ?1"), [id], actor_from)
        .context("no such actor")
}

fn find_actor(conn: &Connection, name: &str) -> Result<Option<Actor>> {
    Ok(conn
        .query_row(&format!("{ACTOR} WHERE name = ?1"), [name], actor_from)
        .optional()?)
}

fn actor_named(conn: &Connection, name: &str) -> Result<Actor> {
    match find_actor(conn, name.trim())? {
        Some(actor) => Ok(actor),
        None => refuse!("nobody here has that name"),
    }
}

fn name_of(conn: &Connection, id: Option<&str>) -> Result<Option<String>> {
    id.map(|id| actor_by_id(conn, id).map(|actor| actor.name))
        .transpose()
}

fn room(conn: &Connection, id: &str) -> Result<Room> {
    conn.query_row(
        "SELECT id, name, owner_id, description, described_by, vibe, vibe_by FROM rooms WHERE id = ?1",
        [id],
        |row| {
            Ok(Room {
                id: row.get(0)?,
                name: row.get(1)?,
                owner_id: row.get(2)?,
                description: row.get(3)?,
                described_by: row.get(4)?,
                vibe: row.get(5)?,
                vibe_by: row.get(6)?,
            })
        },
    )
    .context("no such room")
}

fn room_named(conn: &Connection, name: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT id FROM rooms WHERE name = ?1", [name], |row| {
            row.get(0)
        })
        .optional()?)
}

fn exits(conn: &Connection, room_id: &str) -> Result<BTreeMap<String, String>> {
    let mut query = conn.prepare(
        "SELECT e.direction, r.name FROM exits e JOIN rooms r ON r.id = e.to_id
         WHERE e.room_id = ?1",
    )?;
    let exits = query.query_map([room_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(exits.collect::<rusqlite::Result<_>>()?)
}

/// Room id for an exit, `home`, a person's or agent's name, or a room's name, in that order
fn destination(conn: &Connection, me: &Actor, to: &str) -> Result<String> {
    let exit: Option<String> = conn
        .query_row(
            "SELECT to_id FROM exits WHERE room_id = ?1 AND direction = ?2",
            params![me.place_id, to],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(id) = exit {
        return Ok(id);
    }
    if to.eq_ignore_ascii_case("home") {
        return Ok(me.home_id.clone());
    }
    if let Some(actor) = find_actor(conn, to)? {
        return Ok(actor.home_id);
    }
    if let Some(id) = room_named(conn, to)? {
        return Ok(id);
    }
    // Without naming the exits: players name those, and a refusal is in our own voice
    refuse!(
        "no way there. look shows the exits. You can also go home, to {GREEN}, or to anyone's home \
         by their name"
    )
}

fn thing_from(row: &Row) -> rusqlite::Result<Thing> {
    Ok(Thing {
        id: row.get(0)?,
        name: row.get(1)?,
        description: row.get(2)?,
        described_by: row.get(3)?,
        room_id: row.get(4)?,
        holder_id: row.get(5)?,
        container_id: row.get(6)?,
        owner_id: row.get(7)?,
        is_container: row.get(8)?,
        takeable: row.get(9)?,
    })
}

const THING: &str = "SELECT id, name, description, described_by, room_id, holder_id, container_id,
                            owner_id, is_container, takeable FROM things";

fn thing_by_id(conn: &Connection, id: &str) -> Result<Thing> {
    conn.query_row(&format!("{THING} WHERE id = ?1"), [id], thing_from)
        .context("no such thing")
}

/// A thing by name, in this actor's hands or the room, or inside something that is. The nearest
/// one wins: in hand, then in the room, then inside things.
fn reachable(conn: &Connection, me: &Actor, name: &str) -> Result<Thing> {
    let found: Option<String> = conn
        .query_row(
            "WITH RECURSIVE near (id, name, depth) AS (
                 SELECT id, name, CASE WHEN holder_id = ?1 THEN 0 ELSE 1 END FROM things
                 WHERE holder_id = ?1 OR room_id = ?2
                 UNION ALL
                 SELECT t.id, t.name, near.depth + 2 FROM things t JOIN near ON t.container_id = near.id
             )
             SELECT id FROM near WHERE name = ?3 COLLATE NOCASE ORDER BY depth, id LIMIT 1",
            params![me.id, me.place_id, name.trim()],
            |row| row.get(0),
        )
        .optional()?;
    match found {
        Some(id) => thing_by_id(conn, &id),
        None => refuse!("there is nothing here by that name; look shows what is"),
    }
}

fn in_hand(conn: &Connection, me: &Actor, name: &str) -> Result<Thing> {
    let thing = reachable(conn, me, name)?;
    if thing.holder_id.as_ref() != Some(&me.id) {
        refuse!("take it first");
    }
    Ok(thing)
}

/// Whether `thing` is `other`, or is somewhere inside it
fn inside(conn: &Connection, thing: &Thing, other: &str) -> Result<bool> {
    let mut id = thing.id.clone();
    let mut outer = thing.container_id.clone();
    loop {
        if id == other {
            return Ok(true);
        }
        let Some(next) = outer else { return Ok(false) };
        outer = thing_by_id(conn, &next)?.container_id;
        id = next;
    }
}

/// Who is carrying this, directly or inside something
fn held_by(conn: &Connection, thing: &Thing) -> Result<Option<String>> {
    let mut holder = thing.holder_id.clone();
    let mut outer = thing.container_id.clone();
    while let Some(id) = outer {
        let container = thing_by_id(conn, &id)?;
        holder = container.holder_id;
        outer = container.container_id;
    }
    Ok(holder)
}

fn names(conn: &Connection, column: &str, id: &str) -> Result<Vec<String>> {
    let mut query = conn.prepare(&format!(
        "SELECT name FROM things WHERE {column} = ?1 ORDER BY id"
    ))?;
    let names = query.query_map([id], |row| row.get(0))?;
    Ok(names.collect::<rusqlite::Result<_>>()?)
}

// --- Views ---

fn written(conn: &Connection, text: &str, by: Option<&str>) -> Result<Option<Written>> {
    if text.is_empty() {
        return Ok(None);
    }
    Ok(Some(Written {
        text: text.to_string(),
        by: name_of(conn, by)?.unwrap_or_else(|| "the village".to_string()),
    }))
}

fn place(tx: &Transaction, me: &Actor) -> Result<Place> {
    let here = room(tx, &me.place_id)?;
    let mut query = tx.prepare(
        "SELECT a.id, a.name, p.name FROM actors a LEFT JOIN actors p ON p.id = a.person_id
         WHERE a.place_id = ?1 AND a.id != ?2 ORDER BY a.name",
    )?;
    let present = query
        .query_map(params![here.id, me.id], |row| {
            Ok(Present {
                id: row.get(0)?,
                view: ActorView {
                    name: row.get(1)?,
                    agent_of: row.get(2)?,
                },
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Place {
        owner: name_of(tx, here.owner_id.as_deref())?,
        description: written(tx, &here.description, here.described_by.as_deref())?,
        exits: exits(tx, &here.id)?,
        things: names(tx, "room_id", &here.id)?,
        present,
        you_hold: names(tx, "holder_id", &me.id)?,
        you_may_change_it: may_change_room(tx, me, &here)?,
        room: here.name,
        room_id: here.id,
        vibe: written(tx, &here.vibe, here.vibe_by.as_deref())?,
    })
}

fn view(tx: &Transaction, me: &Actor, thing: &Thing) -> Result<ThingView> {
    Ok(ThingView {
        name: thing.name.clone(),
        description: written(tx, &thing.description, thing.described_by.as_deref())?,
        owner: name_of(tx, thing.owner_id.as_deref())?,
        takeable: thing.takeable,
        contains: if thing.is_container {
            Some(names(tx, "container_id", &thing.id)?)
        } else {
            None
        },
        you_may_change_it: may_change_thing(tx, me, thing)?,
    })
}

fn events(conn: &Connection, filter: &str, args: impl rusqlite::Params) -> Result<Vec<Event>> {
    let mut query = conn.prepare(&format!(
        "SELECT e.seq, e.at, r.name, e.kind, a.name, e.text FROM events e
         JOIN rooms r ON r.id = e.room_id JOIN actors a ON a.id = e.actor_id WHERE {filter}"
    ))?;
    let events = query.query_map(args, |row| {
        Ok(Event {
            seq: row.get(0)?,
            at: row.get(1)?,
            room: row.get(2)?,
            kind: row.get(3)?,
            by: row.get(4)?,
            text: row.get(5)?,
        })
    })?;
    Ok(events.collect::<rusqlite::Result<_>>()?)
}

// --- Changing ---

enum Spot<'a> {
    Room(&'a str),
    Held(&'a str),
    Inside(&'a str),
}

fn place_thing(tx: &Transaction, thing: &Thing, spot: Spot) -> Result<()> {
    let (room, holder, container) = match spot {
        Spot::Room(id) => (Some(id), None, None),
        Spot::Held(id) => (None, Some(id), None),
        Spot::Inside(id) => (None, None, Some(id)),
    };
    tx.execute(
        "UPDATE things SET room_id = ?2, holder_id = ?3, container_id = ?4 WHERE id = ?1",
        params![thing.id, room, holder, container],
    )?;
    Ok(())
}

fn insert_room(tx: &Transaction, name: &str, owner: Option<&str>, about: &str) -> Result<String> {
    let id = new_id();
    tx.execute(
        "INSERT INTO rooms (id, name, owner_id, description, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, name, owner, about, now_ms()],
    )?;
    Ok(id)
}

fn last_seq(conn: &Connection) -> Result<i64> {
    Ok(
        conn.query_row("SELECT coalesce(max(seq), 0) FROM events", [], |row| {
            row.get(0)
        })?,
    )
}

fn record(tx: &Transaction, me: &Actor, kind: &str, text: &str, to: Option<&Actor>) -> Result<()> {
    tx.execute(
        "INSERT INTO events (at, room_id, actor_id, kind, text, to_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![now_ms(), me.place_id, me.id, kind, text, to.map(|a| &a.id)],
    )?;
    Ok(())
}

/// Trim text and refuse what cannot be shown safely. Control characters would reach other
/// people's terminals, where an escape code can do more than draw.
fn clean(what: &str, text: &str, max: usize) -> Result<String> {
    let text = clean_or_empty(what, text, max)?;
    if text.is_empty() {
        refuse!("{what} cannot be empty");
    }
    Ok(text)
}

fn clean_or_empty(what: &str, text: &str, max: usize) -> Result<String> {
    let text = text.trim().replace("\r\n", "\n");
    let length = text.chars().count();
    if length > max {
        refuse!("{what} can be at most {max} characters; that was {length}");
    }
    if text
        .chars()
        .any(|c| c.is_control() && (c != '\n' || max == MAX_NAME))
    {
        refuse!("{what} cannot contain control characters");
    }
    // Overrides and isolates can make text read as something else. Right-to-left letters are fine.
    if text
        .chars()
        .any(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
    {
        refuse!("{what} cannot change the direction of the text around it");
    }
    Ok(text)
}

fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
