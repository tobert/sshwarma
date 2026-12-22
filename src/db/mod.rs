//! Database module for sshwarma
//!
//! Provides persistence for agents, rooms, buffers, rows, and UI state.
//! Uses SQLite with UUIDv7 for primary keys and fractional indexing for ordering.

mod schema;

pub mod agents;
pub mod buffers;
pub mod keys;
pub mod rooms;
pub mod rows;

use anyhow::{Context, Result};
use rusqlite::Connection;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub use schema::{PRESENCE_QUERY, ROW_DEPTH_CTE, SCHEMA, SCHEMA_VERSION};

/// Generate a new UUIDv7 (time-sorted)
pub fn new_id() -> String {
    Uuid::now_v7().to_string()
}

/// Get current Unix timestamp in milliseconds
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time went backwards")
        .as_millis() as i64
}

/// Format a timestamp (milliseconds since epoch) as ISO 8601 string
fn format_timestamp(ms: i64) -> String {
    use chrono::{DateTime, Utc};
    let secs = ms / 1000;
    let nsecs = ((ms % 1000) * 1_000_000) as u32;
    DateTime::<Utc>::from_timestamp(secs, nsecs)
        .map(|dt| dt.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_else(|| format!("{}", ms))
}

/// Database handle (thread-safe via Mutex)
pub struct Database {
    conn: Mutex<Connection>,
}

impl Database {
    /// Acquire the database connection, converting PoisonError to anyhow::Error.
    pub(crate) fn conn(&self) -> Result<MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|e| anyhow::anyhow!("database lock poisoned: {}", e))
    }

    /// Open or create database at path
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open(path.as_ref())
            .with_context(|| format!("failed to open database at {:?}", path.as_ref()))?;
        let db = Self {
            conn: Mutex::new(conn),
        };
        db.init()?;
        Ok(db)
    }

    /// Open in-memory database (for testing)
    pub fn in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().context("failed to open in-memory database")?;
        let db = Self {
            conn: Mutex::new(conn),
        };
        db.init()?;
        Ok(db)
    }

    /// Initialize schema and run migrations
    fn init(&self) -> Result<()> {
        let version = self.get_schema_version()?;

        if version != 0 && version != SCHEMA_VERSION {
            // CREATE TABLE IF NOT EXISTS would silently keep the old tables
            anyhow::bail!(
                "database has schema version {version}, this build needs {SCHEMA_VERSION}, and \
                 there are no migrations yet: move the old file away to start a new world"
            );
        }

        if version == 0 {
            self.conn()?
                .execute_batch(SCHEMA)
                .context("failed to create schema")?;
            self.set_schema_version(SCHEMA_VERSION)?;
            tracing::info!("initialized database schema version {}", SCHEMA_VERSION);
        }

        Ok(())
    }

    /// Get current schema version from user_version pragma
    fn get_schema_version(&self) -> Result<i32> {
        let conn = self.conn()?;
        let version: i32 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .context("failed to get schema version")?;
        Ok(version)
    }

    /// Set schema version using user_version pragma
    fn set_schema_version(&self, version: i32) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(&format!("PRAGMA user_version = {}", version), [])
            .context("failed to set schema version")?;
        Ok(())
    }
}

// =============================================================================
// COMPATIBILITY STUBS - TO BE REMOVED IN TASK 09 (REWRITE CALLERS)
// =============================================================================
// These stubs allow the codebase to compile while we transition to the new
// data model. They will panic if called, indicating callers need rewriting.

/// Legacy message row type - replaced by Row
#[derive(Debug, Clone, Default)]
pub struct MessageRow {
    pub id: i64,
    pub room: String,
    pub sender: String,
    pub sender_name: String,
    pub sender_type: String,
    pub target: Option<String>,
    pub content: String,
    pub message_type: String,
    pub hidden: bool,
    pub created_at: String,
    pub timestamp: String,
}

pub struct UserInfo {
    pub handle: String,
    pub created_at: String,
    pub last_seen: Option<String>,
    pub key_count: usize,
}

/// Legacy room info
#[derive(Debug, Clone)]
pub struct RoomInfo {
    pub name: String,
    pub vibe: Option<String>,
    pub description: Option<String>,
    pub created_at: String,
}

impl Database {
    // --- Legacy stubs that panic - callers need rewriting ---

    #[allow(unused_variables)]
    pub fn touch_user(&self, handle: &str) -> Result<()> {
        // This can be a no-op for now - we don't track "last seen" in the new model
        Ok(())
    }

    /// Start a new session for an agent
    pub fn start_session(&self, session_id: &str, handle: &str) -> Result<()> {
        use agents::{AgentSession, SessionKind};
        // Look up agent by name
        if let Some(agent) = self.get_agent_by_name(handle)? {
            // Create session with the provided ID
            let session = AgentSession {
                id: session_id.to_string(),
                agent_id: agent.id,
                kind: SessionKind::Ssh,
                connected_at: now_ms(),
                disconnected_at: None,
                metadata: None,
            };
            self.insert_session(&session)?;
        }
        Ok(())
    }

    #[allow(unused_variables)]
    pub fn update_session_room(&self, session_id: &str, room: Option<&str>) -> Result<()> {
        // Sessions don't track room in new model - room membership is via presence rows
        Ok(())
    }

    /// Get recent messages from a room's chat buffer
    pub fn recent_messages(&self, room: &str, limit: usize) -> Result<Vec<MessageRow>> {
        // Get room and buffer
        let room_obj = match self.get_room_by_name(room)? {
            Some(r) => r,
            None => return Ok(vec![]),
        };
        let buffer = self.get_or_create_room_chat_buffer(&room_obj.id)?;

        // Get recent rows
        let rows = self.list_recent_buffer_rows(&buffer.id, limit)?;

        // Convert to MessageRow
        let messages = rows
            .into_iter()
            .map(|row| {
                // Look up agent name if available
                let (sender, sender_name, sender_type) =
                    if let Some(agent_id) = &row.source_agent_id {
                        if let Ok(Some(agent)) = self.get_agent(agent_id) {
                            (
                                agent.name.clone(),
                                agent.display_name.unwrap_or(agent.name),
                                agent.kind.as_str().to_string(),
                            )
                        } else {
                            (
                                "unknown".to_string(),
                                "Unknown".to_string(),
                                "unknown".to_string(),
                            )
                        }
                    } else {
                        (
                            "system".to_string(),
                            "System".to_string(),
                            "system".to_string(),
                        )
                    };

                MessageRow {
                    id: 0, // Legacy, not used
                    room: room.to_string(),
                    sender,
                    sender_name,
                    sender_type,
                    target: None,
                    content: row.content.unwrap_or_default(),
                    message_type: row.content_method,
                    hidden: row.hidden,
                    created_at: format_timestamp(row.created_at),
                    timestamp: format_timestamp(row.created_at),
                }
            })
            .collect();

        Ok(messages)
    }

    /// Get room vibe
    pub fn get_vibe(&self, room: &str) -> Result<Option<String>> {
        if let Some(room_obj) = self.get_room_by_name(room)? {
            self.get_room_kv(&room_obj.id, "vibe")
        } else {
            Ok(None)
        }
    }

    /// Set room vibe
    pub fn set_vibe(&self, room: &str, vibe: Option<&str>) -> Result<()> {
        if let Some(room_obj) = self.get_room_by_name(room)? {
            self.set_room_kv(&room_obj.id, "vibe", vibe)?;
        }
        Ok(())
    }

    /// Create the lobby, where everyone arrives
    pub fn bootstrap_world(&self) -> Result<()> {
        self.ensure_room("lobby")
    }

    pub fn ensure_room(&self, room: &str) -> Result<()> {
        // Check if room exists, create if not
        if self.get_room_by_name(room)?.is_none() {
            let room_obj = rooms::Room::new(room);
            self.insert_room(&room_obj)?;
        }
        Ok(())
    }

    pub fn get_rooms(&self) -> Result<Vec<String>> {
        let rooms = self.list_rooms()?;
        Ok(rooms.into_iter().map(|r| r.name).collect())
    }

    pub fn get_exits(&self, room: &str) -> Result<std::collections::HashMap<String, String>> {
        if let Some(room_obj) = self.get_room_by_name(room)? {
            self.get_room_exits(&room_obj.id)
        } else {
            Ok(std::collections::HashMap::new())
        }
    }

    pub fn add_exit(&self, room: &str, direction: &str, target: &str) -> Result<()> {
        if let Some(room_obj) = self.get_room_by_name(room)? {
            self.set_room_exit(&room_obj.id, direction, target)
        } else {
            Ok(())
        }
    }

    pub fn create_room(&self, room: &str, description: Option<&str>) -> Result<()> {
        let room_obj = rooms::Room::new(room);
        self.insert_room(&room_obj)?;
        if let Some(desc) = description {
            self.set_room_kv(&room_obj.id, "description", Some(desc))?;
        }
        Ok(())
    }

    /// List all users (human agents)
    pub fn list_users(&self) -> Result<Vec<UserInfo>> {
        use agents::AgentKind;
        let agents = self.list_agents(Some(AgentKind::Human))?;

        let mut users = Vec::new();
        for agent in agents {
            let key_count = self.list_keys_for_user(&agent.name)?.len();

            users.push(UserInfo {
                handle: agent.name,
                created_at: format_timestamp(agent.created_at),
                last_seen: None, // Not tracked in new model
                key_count,
            });
        }
        Ok(users)
    }

    /// Get all rooms with their info
    pub fn get_all_rooms(&self) -> Result<Vec<RoomInfo>> {
        let rooms = self.list_rooms()?;
        let mut result = Vec::with_capacity(rooms.len());

        for room in rooms {
            let vibe = self.get_room_kv(&room.id, "vibe")?;
            let description = self.get_room_kv(&room.id, "description")?;
            let created_at = format_timestamp(room.created_at);

            result.push(RoomInfo {
                name: room.name,
                vibe,
                description,
                created_at,
            });
        }

        Ok(result)
    }

    // =============================================================================
    // NEW HELPER METHODS FOR MIGRATION
    // =============================================================================

    /// Get or create the main chat buffer for a room (by name)
    ///
    /// Convenience method that takes a room name instead of room_id.
    /// Creates both the room and buffer if they don't exist.
    pub fn get_or_create_room_buffer(&self, room_name: &str) -> Result<buffers::Buffer> {
        // Ensure room exists
        let room = if let Some(r) = self.get_room_by_name(room_name)? {
            r
        } else {
            let r = rooms::Room::new(room_name);
            self.insert_room(&r)?;
            r
        };

        // Get or create the chat buffer
        self.get_or_create_room_chat_buffer(&room.id)
    }

    /// Get the buffer ID for a room (by name), or None if room doesn't exist
    pub fn get_room_buffer_id(&self, room_name: &str) -> Result<Option<String>> {
        if let Some(room) = self.get_room_by_name(room_name)? {
            let buffer = self.get_or_create_room_chat_buffer(&room.id)?;
            Ok(Some(buffer.id))
        } else {
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_new_id_is_valid_uuid() {
        let id = new_id();
        assert!(Uuid::parse_str(&id).is_ok());
    }

    #[test]
    fn test_new_id_is_sortable() {
        let id1 = new_id();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let id2 = new_id();
        // UUIDv7 is time-sorted, so id2 should be greater
        assert!(id2 > id1);
    }

    #[test]
    fn test_database_init() -> Result<()> {
        let db = Database::in_memory()?;
        let version = db.get_schema_version()?;
        assert_eq!(version, SCHEMA_VERSION);
        Ok(())
    }
}
