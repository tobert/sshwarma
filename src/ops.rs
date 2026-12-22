//! Operations on the world, shared by every interface.
//!
//! No formatting: callers decide how to present results.

use std::collections::HashMap;

use anyhow::{anyhow, Result};
use serde::Serialize;

use crate::state::SharedState;

/// Room summary for /look
#[derive(Debug, Clone, Serialize)]
pub struct RoomSummary {
    pub name: String,
    pub description: Option<String>,
    pub users: Vec<String>,
    pub vibe: Option<String>,
    pub exits: HashMap<String, String>,
}

/// Room list entry for /rooms
#[derive(Debug, Clone, Serialize)]
pub struct RoomInfo {
    pub name: String,
    pub user_count: usize,
}

/// Get room summary
pub async fn look(state: &SharedState, room_name: &str) -> Result<RoomSummary> {
    let world = state.world.read().await;
    let room = world
        .get_room(room_name)
        .ok_or_else(|| anyhow!("Room '{}' not found", room_name))?;

    let vibe = state.db.get_vibe(room_name).ok().flatten();
    let exits = state.db.get_exits(room_name).unwrap_or_default();

    Ok(RoomSummary {
        name: room.name.clone(),
        description: room.description.clone(),
        users: room.users(),
        vibe,
        exits,
    })
}

/// Get users in room
pub async fn who(state: &SharedState, room_name: &str) -> Result<Vec<String>> {
    let world = state.world.read().await;
    let room = world
        .get_room(room_name)
        .ok_or_else(|| anyhow!("Room '{}' not found", room_name))?;

    Ok(room.users())
}

/// List all rooms
pub async fn rooms(state: &SharedState) -> Result<Vec<RoomInfo>> {
    let world = state.world.read().await;
    let room_list = world.list_rooms();

    Ok(room_list
        .into_iter()
        .map(|r| RoomInfo {
            name: r.name,
            user_count: r.user_count,
        })
        .collect())
}

/// Get room history
pub async fn history(
    state: &SharedState,
    room_name: &str,
    limit: usize,
) -> Result<Vec<HistoryEntry>> {
    let messages = state.db.recent_messages(room_name, limit)?;

    Ok(messages
        .into_iter()
        .map(|m| HistoryEntry {
            timestamp: m.timestamp[11..16].to_string(), // HH:MM
            sender: m.sender_name,
            content: m.content,
        })
        .collect())
}

/// History entry
#[derive(Debug, Clone, Serialize)]
pub struct HistoryEntry {
    pub timestamp: String,
    pub sender: String,
    pub content: String,
}

/// Get room exits
pub async fn exits(state: &SharedState, room_name: &str) -> Result<HashMap<String, String>> {
    state.db.get_exits(room_name)
}

/// Get vibe for room
pub async fn get_vibe(state: &SharedState, room_name: &str) -> Result<Option<String>> {
    state.db.get_vibe(room_name)
}

/// Set vibe for room
pub async fn set_vibe(state: &SharedState, room_name: &str, vibe: &str) -> Result<()> {
    state.db.set_vibe(room_name, Some(vibe))?;

    // Update in-memory state
    let mut world = state.world.write().await;
    if let Some(room) = world.get_room_mut(room_name) {
        room.context.vibe = Some(vibe.to_string());
    }

    Ok(())
}

/// Say something to the room
pub async fn say(state: &SharedState, room_name: &str, sender: &str, message: &str) -> Result<()> {
    use crate::db::rows::Row;

    // Get or create the room's buffer
    let buffer = state.db.get_or_create_room_buffer(room_name)?;

    // Get agent ID for sender (create if needed)
    let agent_id = state.db.get_or_create_human_agent(sender)?.id;

    // Create and add the row
    let mut row = Row::message(&buffer.id, &agent_id, message, false);
    state.db.append_row(&mut row)?;

    Ok(())
}

// Navigation operations

fn no_such_room(name: &str) -> anyhow::Error {
    anyhow!("No room named '{name}'. Use /create {name} to make one.")
}

/// Join a room
pub async fn join(
    state: &SharedState,
    username: &str,
    current_room: Option<&str>,
    target_room: &str,
) -> Result<RoomSummary> {
    if state.world.read().await.get_room(target_room).is_none() {
        return Err(no_such_room(target_room));
    }
    // Ensure room buffer exists in database (outside lock)
    let buffer = state.db.get_or_create_room_buffer(target_room)?;

    // One write lock, and nobody leaves until the target is known to exist
    {
        let mut world = state.world.write().await;
        let room = world
            .get_room_mut(target_room)
            .ok_or_else(|| no_such_room(target_room))?;
        room.add_user(username.to_string());
        if room.buffer_id.is_none() {
            room.set_buffer_id(buffer.id.clone());
        }
        if let Some(room) = current_room.and_then(|name| world.get_room_mut(name)) {
            room.remove_user(username);
        }
    }

    look(state, target_room).await
}

/// Everyone starts here
pub const LOBBY: &str = "lobby";

/// Put a new session in the lobby
pub async fn arrive(state: &SharedState, username: &str) -> Result<RoomSummary> {
    {
        let mut world = state.world.write().await;
        if world.get_room(LOBBY).is_none() {
            world.create_room(LOBBY.to_string());
        }
    }
    join(state, username, None, LOBBY).await
}

/// Take a session out of the world, because it ended
pub async fn depart(state: &SharedState, username: &str, room_name: &str) {
    let mut world = state.world.write().await;
    if let Some(room) = world.get_room_mut(room_name) {
        room.remove_user(username);
    }
}

/// Create a new room
pub async fn create_room(
    state: &SharedState,
    username: &str,
    room_name: &str,
    current_room: Option<&str>,
) -> Result<RoomSummary> {
    // Validate name
    if !room_name
        .chars()
        .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
    {
        return Err(anyhow!(
            "Room name can only contain letters, numbers, dashes, and underscores."
        ));
    }

    // DB write first — if we crash after this, there's a room in DB with no
    // in-memory state, which is fine (it'll be loaded on next startup).
    // The reverse (in-memory ghost room with no DB row) is worse.
    state.db.create_room(room_name, None)?;

    // Single write lock: check doesn't exist, leave old room, create, join.
    {
        let mut world = state.world.write().await;
        if world.get_room(room_name).is_some() {
            return Err(anyhow!(
                "Room '{}' already exists. Use /join {} to enter.",
                room_name,
                room_name
            ));
        }

        if let Some(current) = current_room {
            if let Some(room) = world.get_room_mut(current) {
                room.remove_user(username);
            }
        }

        world.create_room(room_name.to_string());
        if let Some(room) = world.get_room_mut(room_name) {
            room.add_user(username.to_string());
        }
    }

    look(state, room_name).await
}

/// Navigate via exit
pub async fn go(
    state: &SharedState,
    username: &str,
    current_room: &str,
    direction: &str,
) -> Result<RoomSummary> {
    let exits = state.db.get_exits(current_room)?;

    match exits.get(direction) {
        Some(target) => join(state, username, Some(current_room), target).await,
        None => {
            if exits.is_empty() {
                Err(anyhow!("No exits from this room."))
            } else {
                let available: Vec<_> = exits.keys().collect();
                Err(anyhow!(
                    "No exit '{}'. Available: {}",
                    direction,
                    available
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            }
        }
    }
}

/// Dig an exit
pub async fn dig(
    state: &SharedState,
    from_room: &str,
    direction: &str,
    to_room: &str,
) -> Result<String> {
    // Create exit
    state.db.add_exit(from_room, direction, to_room)?;

    // Create reverse exit
    let reverse = match direction {
        "north" => "south",
        "south" => "north",
        "east" => "west",
        "west" => "east",
        "up" => "down",
        "down" => "up",
        "in" => "out",
        "out" => "in",
        _ => "back",
    };

    state.db.add_exit(to_room, reverse, from_room)?;

    Ok(reverse.to_string())
}
