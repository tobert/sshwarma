//! World state: rooms and their contents
//!
//! Rooms are in-memory representations synced with the database.
//! Messages are stored in the Row/Buffer system, not in Room structs.

use chrono::{DateTime, Utc};
use std::collections::HashMap;
use uuid::Uuid;

/// A room people and agents can be in
pub struct Room {
    pub id: RoomId,
    pub name: String,
    pub description: Option<String>,
    pub created_at: DateTime<Utc>,
    /// One entry per open session, so a name stays until its last session leaves
    sessions: Vec<String>,
    /// Buffer ID for the room's main chat buffer (from database)
    /// None if the room buffer hasn't been created yet
    pub buffer_id: Option<String>,
    pub context: RoomContext,
}

/// Unique identifier for a room
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RoomId(pub Uuid);

impl RoomId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for RoomId {
    fn default() -> Self {
        Self::new()
    }
}

/// Rich context for a room beyond basic metadata
#[derive(Debug, Clone, Default)]
pub struct RoomContext {
    /// The vibe - atmosphere, mood, creative direction
    pub vibe: Option<String>,
    /// Exits to other rooms (direction -> room_name)
    pub exits: HashMap<String, String>,
}

impl Room {
    pub fn new(name: String) -> Self {
        Self {
            id: RoomId::new(),
            name,
            description: None,
            created_at: Utc::now(),
            sessions: Vec::new(),
            buffer_id: None,
            context: RoomContext::default(),
        }
    }

    /// Create a room with an existing buffer ID (from database)
    pub fn with_buffer(name: String, buffer_id: String) -> Self {
        Self {
            id: RoomId::new(),
            name,
            description: None,
            created_at: Utc::now(),
            sessions: Vec::new(),
            buffer_id: Some(buffer_id),
            context: RoomContext::default(),
        }
    }

    /// Everyone here, in the order they arrived
    pub fn users(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for name in &self.sessions {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        names
    }

    /// Record that one of this person's sessions came in
    pub fn add_user(&mut self, username: String) {
        self.sessions.push(username);
    }

    /// Record that one of this person's sessions left
    pub fn remove_user(&mut self, username: &str) {
        if let Some(at) = self.sessions.iter().position(|name| name == username) {
            self.sessions.remove(at);
        }
    }

    /// Get the buffer ID, panicking if not set
    /// Use this when you're certain the buffer has been initialized
    pub fn buffer_id(&self) -> &str {
        self.buffer_id
            .as_deref()
            .expect("room buffer not initialized")
    }

    /// Set the buffer ID (typically after creating via db.get_or_create_room_buffer)
    pub fn set_buffer_id(&mut self, buffer_id: String) {
        self.buffer_id = Some(buffer_id);
    }
}

/// Summary info for room listing
pub struct RoomSummary {
    pub name: String,
    pub user_count: usize,
}

/// The world: collection of rooms
pub struct World {
    pub rooms: HashMap<String, Room>,
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

impl World {
    pub fn new() -> Self {
        Self {
            rooms: HashMap::new(),
        }
    }

    pub fn create_room(&mut self, name: String) -> &Room {
        let room = Room::new(name.clone());
        self.rooms.insert(name.clone(), room);
        self.rooms.get(&name).unwrap()
    }

    /// Create a room with an existing buffer ID
    pub fn create_room_with_buffer(&mut self, name: String, buffer_id: String) -> &Room {
        let room = Room::with_buffer(name.clone(), buffer_id);
        self.rooms.insert(name.clone(), room);
        self.rooms.get(&name).unwrap()
    }

    pub fn get_room(&self, name: &str) -> Option<&Room> {
        self.rooms.get(name)
    }

    pub fn get_room_mut(&mut self, name: &str) -> Option<&mut Room> {
        self.rooms.get_mut(name)
    }

    pub fn list_rooms(&self) -> Vec<RoomSummary> {
        self.rooms
            .values()
            .map(|r| RoomSummary {
                name: r.name.clone(),
                user_count: r.users().len(),
            })
            .collect()
    }
}
