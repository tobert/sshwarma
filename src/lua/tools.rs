//! The `tools` table: everything our terminal Lua can ask of Rust.

use crate::lua::context::{build_notifications_table, NotificationLevel, PendingNotification};
use crate::lua::dirty::DirtyState;
use crate::state::SharedState;
use crate::status::{Status, StatusTracker};
use mlua::{Lua, Result as LuaResult, Value};
use std::sync::Arc;

/// Who this session is and where they are. Names are looked up when shown.
#[derive(Clone)]
pub struct SessionContext {
    /// Agent UUID from agents table
    pub agent_id: String,
    /// Current room ID (UUID from rooms table, None if in lobby)
    pub room_id: Option<String>,
}

/// Current input line state for Lua rendering
#[derive(Clone, Default)]
pub struct InputState {
    /// Current input text
    pub text: String,
    /// Cursor position (byte offset)
    pub cursor: usize,
    /// Prompt string (e.g., "lobby> ")
    pub prompt: String,
    /// Hardware cursor row (1-indexed, set by Lua after rendering)
    pub cursor_row: usize,
    /// Hardware cursor column (1-indexed, set by Lua after rendering)
    pub cursor_col: usize,
}

/// Shared state holder for Lua callbacks
///
/// Uses Arc for thread-safe sharing across async handlers and
/// spawned tasks (required for russh's Send+Sync handler bounds).
#[derive(Clone)]
pub struct LuaToolState {
    /// Participant status tracker (thinking, running tool, etc.)
    status_tracker: Arc<StatusTracker>,
    /// Pending notifications queue (Rust adds, Lua drains)
    pending_notifications: Arc<std::sync::RwLock<Vec<PendingNotification>>>,
    /// Shared application state for extended data access (world, ledger, etc.)
    shared_state: Arc<std::sync::RwLock<Option<Arc<SharedState>>>>,
    /// Session context (user, model, room) for wrap operations
    session_context: Arc<std::sync::RwLock<Option<SessionContext>>>,
    /// Current input line state (for Lua to render)
    input_state: Arc<std::sync::RwLock<InputState>>,
    /// Tag-based dirty tracking for partial screen updates
    /// Lua defines regions; Rust provides primitives
    dirty: Arc<DirtyState>,
}

impl LuaToolState {
    /// Create a new tool state
    pub fn new() -> Self {
        Self {
            status_tracker: Arc::new(StatusTracker::new()),
            pending_notifications: Arc::new(std::sync::RwLock::new(Vec::new())),
            shared_state: Arc::new(std::sync::RwLock::new(None)),
            session_context: Arc::new(std::sync::RwLock::new(None)),
            input_state: Arc::new(std::sync::RwLock::new(InputState::default())),
            dirty: Arc::new(DirtyState::new()),
        }
    }

    /// Get the dirty state for screen refresh task
    ///
    /// Screen loop waits on `dirty.notified()` and calls `dirty.take()` to get dirty tags.
    pub fn dirty(&self) -> &Arc<DirtyState> {
        &self.dirty
    }

    /// Mark a tag dirty for partial screen updates
    ///
    /// Conventional tags: "status", "chat", "input"
    /// Lua can define its own tag names for custom layouts.
    pub fn mark_dirty(&self, tag: &str) {
        self.dirty.mark(tag);
    }

    /// Update the current input state (called by handler on keystroke)
    pub fn set_input(&self, text: &str, cursor: usize, prompt: &str) {
        if let Ok(mut guard) = self.input_state.write() {
            guard.text = text.to_string();
            guard.cursor = cursor;
            guard.prompt = prompt.to_string();
        }
        self.mark_dirty("input");
    }

    /// Get the current input state
    pub fn input_state(&self) -> InputState {
        self.input_state
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// Set the hardware cursor position (called by Lua after rendering input)
    ///
    /// Row and column are 1-indexed ANSI positions.
    pub fn set_cursor_pos(&self, row: usize, col: usize) {
        if let Ok(mut guard) = self.input_state.write() {
            guard.cursor_row = row;
            guard.cursor_col = col;
        }
    }

    /// Get the status tracker
    pub fn status_tracker(&self) -> &Arc<StatusTracker> {
        &self.status_tracker
    }

    /// Set a participant's status
    pub fn set_status(&self, name: &str, status: Status) {
        self.status_tracker.set(name, status);
        self.mark_dirty("status");
    }

    /// Get a participant's status
    pub fn get_status(&self, name: &str) -> Status {
        self.status_tracker.get(name)
    }

    /// Push a notification to the queue
    pub fn push_notification(&self, message: String, ttl_ms: i64) {
        self.push_notification_with_level(message, ttl_ms, NotificationLevel::Info);
    }

    /// Push a notification with a specific level
    pub fn push_notification_with_level(
        &self,
        message: String,
        ttl_ms: i64,
        level: NotificationLevel,
    ) {
        let notification = PendingNotification {
            message,
            created_at_ms: chrono::Utc::now().timestamp_millis(),
            ttl_ms,
            level,
        };
        if let Ok(mut guard) = self.pending_notifications.write() {
            guard.push(notification);
        }
        self.mark_dirty("status");
    }

    /// Drain all pending notifications
    fn drain_notifications(&self) -> Vec<PendingNotification> {
        self.pending_notifications
            .write()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default()
    }

    /// Set the shared state for extended data access
    ///
    /// Call this before wrap operations that need access to world, ledger, etc.
    pub fn set_shared_state(&self, state: Option<Arc<SharedState>>) {
        if let Ok(mut guard) = self.shared_state.write() {
            *guard = state;
        }
    }

    /// Get a clone of the shared state if set
    pub fn shared_state(&self) -> Option<Arc<SharedState>> {
        self.shared_state
            .read()
            .ok()
            .and_then(|guard| guard.clone())
    }

    /// Set the session context for wrap operations
    pub fn set_session_context(&self, ctx: Option<SessionContext>) {
        if let Ok(mut guard) = self.session_context.write() {
            let room_id = ctx.as_ref().and_then(|c| c.room_id.clone());
            tracing::info!(?room_id, "set_session_context");
            *guard = ctx;
        }
        // Room/context change affects all regions
        self.dirty.mark_many(["status", "chat", "input"]);
    }

    /// Get the current room name by looking up room_id in the database
    pub fn current_room_name(&self) -> Option<String> {
        let room_id = self.session_context()?.room_id.clone()?;
        let shared = self.shared_state()?;
        shared.db.get_room(&room_id).ok().flatten().map(|r| r.name)
    }

    /// Get the current agent name by looking up agent_id in the database
    pub fn current_agent_name(&self) -> Option<String> {
        let agent_id = self.session_context()?.agent_id.clone();
        let shared = self.shared_state()?;
        shared
            .db
            .get_agent(&agent_id)
            .ok()
            .flatten()
            .map(|a| a.name)
    }

    /// Get a clone of the session context if set
    pub fn session_context(&self) -> Option<SessionContext> {
        let ctx = self
            .session_context
            .read()
            .ok()
            .and_then(|guard| guard.clone());
        let room_id = ctx.as_ref().and_then(|c| c.room_id.clone());
        tracing::debug!(?room_id, "session_context read");
        ctx
    }

    /// Clear the session context (cleanup after wrap operations)
    pub fn clear_session_context(&self) {
        self.set_session_context(None);
    }
}

impl Default for LuaToolState {
    fn default() -> Self {
        Self::new()
    }
}

/// Register all tool functions in the Lua state
///
/// Creates a global `tools` table with:
/// - `tools.clear_notifications()` - drains pending notifications
/// - `tools.cached(key)` - reads from cache
///
/// For HUD state, use `sshwarma.call("status")` instead.
pub fn register_tools(lua: &Lua, state: LuaToolState) -> LuaResult<()> {
    let tools = lua.create_table()?;

    // tools.clear_notifications() -> array of notifications
    let clear_notifications_fn = {
        let state = state.clone();
        lua.create_function(move |lua, ()| {
            let notifications = state.drain_notifications();
            if notifications.is_empty() {
                Ok(Value::Nil)
            } else {
                Ok(Value::Table(build_notifications_table(
                    lua,
                    &notifications,
                )?))
            }
        })?
    };
    tools.set("clear_notifications", clear_notifications_fn)?;

    // tools.notify(message, [level], [ttl_ms]) -> nil
    // Pushes a notification to the queue
    // level: "info" (default), "warning", "error"
    // ttl_ms: time-to-live in milliseconds (default: 5000)
    let notify_fn = {
        let state = state.clone();
        lua.create_function(
            move |_lua, (message, level, ttl_ms): (String, Option<String>, Option<i64>)| {
                let level = match level.as_deref() {
                    Some("error") => NotificationLevel::Error,
                    Some("warning") => NotificationLevel::Warning,
                    _ => NotificationLevel::Info,
                };
                let ttl = ttl_ms.unwrap_or(5000);
                state.push_notification_with_level(message, ttl, level);
                Ok(())
            },
        )?
    };
    tools.set("notify", notify_fn)?;

    // Room/participant tools (query live data from session_context, shared_state, status_tracker)

    // tools.look() -> room summary
    let look_fn = {
        let state = state.clone();
        lua.create_function(move |lua, ()| {
            let result = lua.create_table()?;

            // Get room_id from session context, then look up room name
            let room_id = state.session_context().and_then(|ctx| ctx.room_id.clone());
            let Some(shared) = state.shared_state() else {
                result.set("room", Value::Nil)?;
                return Ok(result);
            };
            let room_name = room_id
                .and_then(|id| shared.db.get_room(&id).ok().flatten())
                .map(|r| r.name);

            if let Some(ref room) = room_name {
                result.set("room", room.clone())?;
            } else {
                result.set("room", Value::Nil)?;
                return Ok(result);
            }

            let room_name = room_name.unwrap();

            // Get room from world
            {
                let world = tokio::task::block_in_place(|| shared.world.blocking_read());
                if let Some(room) = world.get_room(&room_name) {
                    // Description
                    if let Some(ref desc) = room.description {
                        result.set("description", desc.clone())?;
                    } else {
                        result.set("description", Value::Nil)?;
                    }

                    // Users array
                    let users_table = lua.create_table()?;
                    for (i, user) in room.users.iter().enumerate() {
                        users_table.set(i + 1, user.clone())?;
                    }
                    result.set("users", users_table)?;
                }
            }

            // Get vibe from DB
            let vibe = shared.db.get_vibe(&room_name).ok().flatten();
            if let Some(v) = vibe {
                result.set("vibe", v)?;
            } else {
                result.set("vibe", Value::Nil)?;
            }

            // Get exits from DB
            let exits = shared.db.get_exits(&room_name).unwrap_or_default();
            let exits_table = lua.create_table()?;
            for (dir, dest) in exits {
                exits_table.set(dir, dest)?;
            }
            result.set("exits", exits_table)?;

            Ok(result)
        })?
    };
    tools.set("look", look_fn)?;

    // tools.status() -> {room = {name, vibe}, exits, participants} for the status bars
    let status_fn = {
        let state = state.clone();
        lua.create_function(move |lua, ()| {
            let result = lua.create_table()?;
            let (Some(shared), Some(name)) = (state.shared_state(), state.current_room_name())
            else {
                return Ok(result);
            };

            let room = lua.create_table()?;
            room.set("name", name.as_str())?;
            room.set(
                "vibe",
                shared.db.get_vibe(&name).map_err(mlua::Error::external)?,
            )?;
            result.set("room", room)?;
            result.set(
                "exits",
                shared.db.get_exits(&name).map_err(mlua::Error::external)?,
            )?;

            let participants = lua.create_table()?;
            let world = tokio::task::block_in_place(|| shared.world.blocking_read());
            for user in world
                .get_room(&name)
                .map(|r| r.users.as_slice())
                .unwrap_or(&[])
            {
                let status = state.get_status(user);
                let entry = lua.create_table()?;
                entry.set("name", user.as_str())?;
                entry.set("status", status.text())?;
                entry.set("active", status.is_active())?;
                participants.push(entry)?;
            }
            result.set("participants", participants)?;
            Ok(result)
        })?
    };
    tools.set("status", status_fn)?;

    // tools.who() -> participant list with status
    let who_fn = {
        let state = state.clone();
        lua.create_function(move |lua, ()| {
            let list = lua.create_table()?;
            let mut idx = 1;

            // Get room name from session context
            let room_name = state.current_room_name();

            if let Some(shared) = state.shared_state() {
                // Get users from room
                if let Some(ref room) = room_name {
                    let world = tokio::task::block_in_place(|| shared.world.blocking_read());
                    if let Some(room_data) = world.get_room(room) {
                        for user in &room_data.users {
                            let entry = lua.create_table()?;
                            entry.set("name", user.clone())?;
                            entry.set("is_model", false)?;
                            let status = state.get_status(user);
                            entry.set("status", status.text())?;
                            entry.set("glyph", status.glyph())?;
                            list.set(idx, entry)?;
                            idx += 1;
                        }
                    }
                }
            }

            Ok(list)
        })?
    };
    tools.set("who", who_fn)?;

    // tools.exits() -> direction to destination map
    let exits_fn = {
        let state = state.clone();
        lua.create_function(move |lua, ()| {
            let map = lua.create_table()?;

            // Get room name from session context
            let room_name = state.current_room_name();

            if let (Some(shared), Some(room)) = (state.shared_state(), room_name) {
                let exits = shared.db.get_exits(&room).unwrap_or_default();
                for (dir, dest) in exits {
                    map.set(dir, dest)?;
                }
            }

            Ok(map)
        })?
    };
    tools.set("exits", exits_fn)?;

    // tools.vibe() -> string or nil
    let vibe_fn = {
        let state = state.clone();
        lua.create_function(move |_lua, ()| {
            // Get room name from session context
            let room_name = state.current_room_name();

            if let (Some(shared), Some(room)) = (state.shared_state(), room_name) {
                Ok(shared.db.get_vibe(&room).ok().flatten())
            } else {
                Ok(None)
            }
        })?
    };
    tools.set("vibe", vibe_fn)?;

    // tools.session() -> session info including username and room_name
    let session_fn = {
        let state = state.clone();
        lua.create_function(move |lua, ()| {
            let result = lua.create_table()?;
            let tracker = state.status_tracker();
            result.set("start_ms", tracker.session_start().timestamp_millis())?;
            result.set("duration", tracker.duration_string())?;
            // Spinner frame: tick-based, advances every 100ms
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            let spinner_frame = ((now / 100) % 10) as u8;
            result.set("spinner_frame", spinner_frame)?;

            // Add session context (agent_id, room_id)
            if let Some(ctx) = state.session_context() {
                result.set("agent_id", ctx.agent_id.clone())?;
                if let Some(ref room_id) = ctx.room_id {
                    result.set("room_id", room_id.clone())?;
                }
            }

            Ok(result)
        })?
    };
    tools.set("session", session_fn)?;

    // tools.input() -> {text, cursor, prompt}
    let input_fn = {
        let state = state.clone();
        lua.create_function(move |lua, ()| {
            let input = state.input_state();
            let result = lua.create_table()?;
            result.set("text", input.text)?;
            result.set("cursor", input.cursor)?;
            result.set("prompt", input.prompt)?;
            Ok(result)
        })?
    };
    tools.set("input", input_fn)?;

    // tools.set_input(text, cursor, prompt) -> nil
    // Update the input state (called from Lua input module)
    let set_input_fn = {
        let state = state.clone();
        lua.create_function(
            move |_lua, (text, cursor, prompt): (String, usize, Option<String>)| {
                let prompt = prompt.unwrap_or_else(|| "> ".to_string());
                state.set_input(&text, cursor, &prompt);
                Ok(())
            },
        )?
    };
    tools.set("set_input", set_input_fn)?;

    // tools.set_cursor_pos(row, col) -> nil
    // Set hardware cursor position (called by Lua after rendering input bar)
    // Row and col are 1-indexed ANSI positions
    let set_cursor_pos_fn = {
        let state = state.clone();
        lua.create_function(move |_lua, (row, col): (usize, usize)| {
            state.set_cursor_pos(row, col);
            Ok(())
        })?
    };
    tools.set("set_cursor_pos", set_cursor_pos_fn)?;

    // tools.mark_dirty(tag) -> nil
    // Mark a region tag dirty for partial screen updates
    // Conventional tags: "status", "chat", "input" (Lua can define others)
    let mark_dirty_fn = {
        let state = state.clone();
        lua.create_function(move |_lua, tag: String| {
            state.mark_dirty(&tag);
            Ok(())
        })?
    };
    tools.set("mark_dirty", mark_dirty_fn)?;

    // Extended data tools (require SharedState)

    // tools.history([limit]) -> [{author, content, timestamp, row_id}], oldest first
    let history_fn = {
        let state = state.clone();
        lua.create_function(move |lua, limit: Option<usize>| {
            let list = lua.create_table()?;
            let (Some(shared), Some(room)) = (state.shared_state(), state.current_room_name())
            else {
                return Ok(list);
            };
            let db = &shared.db;
            let rows = db
                .get_or_create_room_buffer(&room)
                .and_then(|buffer| db.list_recent_buffer_rows(&buffer.id, limit.unwrap_or(30)))
                .map_err(mlua::Error::external)?;

            for db_row in rows {
                if db_row.ephemeral || !db_row.content_method.starts_with("message.") {
                    continue;
                }
                let author = match &db_row.source_agent_id {
                    Some(id) => db
                        .get_agent(id)
                        .map_err(mlua::Error::external)?
                        .map(|a| a.name),
                    None => None,
                };
                let row = lua.create_table()?;
                row.set("author", author.unwrap_or_else(|| "system".to_string()))?;
                row.set("content", db_row.content)?;
                row.set("timestamp", db_row.created_at)?;
                row.set("row_id", db_row.id)?;
                list.push(row)?;
            }
            Ok(list)
        })?
    };
    tools.set("history", history_fn)?;

    // tools.rooms() -> [{name, user_count, model_count, description}]
    let rooms_fn = {
        let state = state.clone();
        lua.create_function(move |lua, ()| {
            let list = lua.create_table()?;

            if let Some(shared) = state.shared_state() {
                let world = tokio::task::block_in_place(|| shared.world.blocking_read());
                for (idx, (name, room)) in (1..).zip(world.rooms.iter()) {
                    let row = lua.create_table()?;
                    row.set("name", name.clone())?;
                    row.set("user_count", room.users.len())?;
                    if let Some(ref desc) = room.description {
                        row.set("description", desc.clone())?;
                    }
                    list.set(idx, row)?;
                }
            }

            Ok(list)
        })?
    };
    tools.set("rooms", rooms_fn)?;

    // tools.current_user() -> {name} or nil
    let current_user_fn = {
        let state = state.clone();
        lua.create_function(move |lua, ()| {
            if let Some(name) = state.current_agent_name() {
                let result = lua.create_table()?;
                result.set("name", name)?;
                Ok(Value::Table(result))
            } else {
                Ok(Value::Nil)
            }
        })?
    };
    tools.set("current_user", current_user_fn)?;

    // Utility tools

    // tools.display_width(text) -> int
    // Returns terminal display width of text
    // Uses unicode-display-width which correctly handles:
    // - Private Use Area (powerline glyphs) -> 1
    // - Grapheme clusters (emoji with skin tones, ZWJ sequences)
    // - East Asian wide characters -> 2
    let display_width_fn =
        lua.create_function(|_, text: String| Ok(unicode_display_width::width(&text)))?;
    tools.set("display_width", display_width_fn)?;

    // tools.log_info(msg, fields) -> nil
    let log_info_fn = lua.create_function(|_, (msg, fields): (String, Option<Value>)| {
        match fields {
            Some(Value::Table(t)) => {
                let json = lua_to_json(&Value::Table(t)).unwrap_or_default();
                tracing::info!(message = %msg, lua_fields = %json);
            }
            _ => {
                tracing::info!(message = %msg);
            }
        }
        Ok(())
    })?;
    tools.set("log_info", log_info_fn)?;

    // tools.log_warn(msg, fields) -> nil
    let log_warn_fn = lua.create_function(|_, (msg, fields): (String, Option<Value>)| {
        match fields {
            Some(Value::Table(t)) => {
                let json = lua_to_json(&Value::Table(t)).unwrap_or_default();
                tracing::warn!(message = %msg, lua_fields = %json);
            }
            _ => {
                tracing::warn!(message = %msg);
            }
        }
        Ok(())
    })?;
    tools.set("log_warn", log_warn_fn)?;

    // tools.log_error(msg, fields) -> nil
    let log_error_fn = lua.create_function(|_, (msg, fields): (String, Option<Value>)| {
        match fields {
            Some(Value::Table(t)) => {
                let json = lua_to_json(&Value::Table(t)).unwrap_or_default();
                tracing::error!(message = %msg, lua_fields = %json);
            }
            _ => {
                tracing::error!(message = %msg);
            }
        }
        Ok(())
    })?;
    tools.set("log_error", log_error_fn)?;

    // tools.log_debug(msg, fields) -> nil
    let log_debug_fn = lua.create_function(|_, (msg, fields): (String, Option<Value>)| {
        match fields {
            Some(Value::Table(t)) => {
                let json = lua_to_json(&Value::Table(t)).unwrap_or_default();
                tracing::debug!(message = %msg, lua_fields = %json);
            }
            _ => {
                tracing::debug!(message = %msg);
            }
        }
        Ok(())
    })?;
    tools.set("log_debug", log_debug_fn)?;

    // =========================================================================
    // Command Operations (structured data, not formatted strings)
    // =========================================================================

    // tools.join(room_name) -> {success, room, error}
    let join_fn = {
        let state = state.clone();
        lua.create_function(move |lua, room_name: String| {
            let result = lua.create_table()?;

            let shared = match state.shared_state() {
                Some(s) => s,
                None => {
                    result.set("success", false)?;
                    result.set("error", "no shared state")?;
                    return Ok(result);
                }
            };

            let session = match state.session_context() {
                Some(s) => s,
                None => {
                    result.set("success", false)?;
                    result.set("error", "no session context")?;
                    return Ok(result);
                }
            };

            // Look up agent name from agent_id
            let agent_name = match shared.db.get_agent(&session.agent_id).ok().flatten() {
                Some(a) => a.name,
                None => {
                    result.set("success", false)?;
                    result.set("error", "agent not found")?;
                    return Ok(result);
                }
            };

            // Look up current room name from room_id
            let current_room_name = session
                .room_id
                .as_ref()
                .and_then(|id| shared.db.get_room(id).ok().flatten())
                .map(|r| r.name);

            // Use ops::join
            match tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current().block_on(crate::ops::join(
                    &shared,
                    &agent_name,
                    current_room_name.as_deref(),
                    &room_name,
                ))
            }) {
                Ok(room_summary) => {
                    // Look up room_id from room_name
                    let room_id = shared
                        .db
                        .get_room_by_name(&room_name)
                        .ok()
                        .flatten()
                        .map(|r| r.id);

                    // Update session context with new room
                    state.set_session_context(Some(crate::lua::SessionContext {
                        agent_id: session.agent_id.clone(),
                        room_id,
                    }));

                    result.set("success", true)?;
                    let room_table = lua.create_table()?;
                    room_table.set("name", room_summary.name)?;
                    if let Some(desc) = room_summary.description {
                        room_table.set("description", desc)?;
                    }
                    if let Some(vibe) = room_summary.vibe {
                        room_table.set("vibe", vibe)?;
                    }
                    let users_table = lua.create_table()?;
                    for (i, user) in room_summary.users.iter().enumerate() {
                        users_table.set(i + 1, user.clone())?;
                    }
                    room_table.set("users", users_table)?;
                    result.set("room", room_table)?;
                }
                Err(e) => {
                    result.set("success", false)?;
                    result.set("error", e.to_string())?;
                }
            }

            Ok(result)
        })?
    };
    tools.set("join", join_fn)?;

    // tools.create(room_name, description?) -> {success, room, error}
    let create_fn = {
        let state = state.clone();
        lua.create_function(
            move |lua, (room_name, _description): (String, Option<String>)| {
                let result = lua.create_table()?;

                let shared = match state.shared_state() {
                    Some(s) => s,
                    None => {
                        result.set("success", false)?;
                        result.set("error", "no shared state")?;
                        return Ok(result);
                    }
                };

                let session = match state.session_context() {
                    Some(s) => s,
                    None => {
                        result.set("success", false)?;
                        result.set("error", "no session context")?;
                        return Ok(result);
                    }
                };

                // Look up agent name from agent_id
                let agent_name = match shared.db.get_agent(&session.agent_id).ok().flatten() {
                    Some(a) => a.name,
                    None => {
                        result.set("success", false)?;
                        result.set("error", "agent not found")?;
                        return Ok(result);
                    }
                };

                // Look up current room name from room_id
                let current_room_name = session
                    .room_id
                    .as_ref()
                    .and_then(|id| shared.db.get_room(id).ok().flatten())
                    .map(|r| r.name);

                // Use ops::create_room
                match tokio::task::block_in_place(|| {
                    tokio::runtime::Handle::current().block_on(crate::ops::create_room(
                        &shared,
                        &agent_name,
                        &room_name,
                        current_room_name.as_deref(),
                    ))
                }) {
                    Ok(room_summary) => {
                        // Look up room_id from room_name
                        let room_id = shared
                            .db
                            .get_room_by_name(&room_name)
                            .ok()
                            .flatten()
                            .map(|r| r.id);

                        // Update session context with new room (create auto-joins)
                        state.set_session_context(Some(crate::lua::SessionContext {
                            agent_id: session.agent_id.clone(),
                            room_id,
                        }));

                        result.set("success", true)?;
                        let room_table = lua.create_table()?;
                        room_table.set("name", room_summary.name)?;
                        result.set("room", room_table)?;
                    }
                    Err(e) => {
                        result.set("success", false)?;
                        result.set("error", e.to_string())?;
                    }
                }

                Ok(result)
            },
        )?
    };
    tools.set("create", create_fn)?;

    // tools.leave() -> {success, error}
    let leave_fn = {
        let state = state.clone();
        lua.create_function(move |lua, ()| {
            let result = lua.create_table()?;

            let shared = match state.shared_state() {
                Some(s) => s,
                None => {
                    result.set("success", false)?;
                    result.set("error", "no shared state")?;
                    return Ok(result);
                }
            };

            let session = match state.session_context() {
                Some(s) => s,
                None => {
                    result.set("success", false)?;
                    result.set("error", "no session context")?;
                    return Ok(result);
                }
            };

            // Look up agent name from agent_id
            let agent_name = match shared.db.get_agent(&session.agent_id).ok().flatten() {
                Some(a) => a.name,
                None => {
                    result.set("success", false)?;
                    result.set("error", "agent not found")?;
                    return Ok(result);
                }
            };

            // Look up room name from room_id
            let room_name = match session
                .room_id
                .as_ref()
                .and_then(|id| shared.db.get_room(id).ok().flatten())
                .map(|r| r.name)
            {
                Some(r) => r,
                None => {
                    result.set("success", false)?;
                    result.set("error", "not in a room")?;
                    return Ok(result);
                }
            };

            // Use ops::leave
            match tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current().block_on(crate::ops::leave(
                    &shared,
                    &agent_name,
                    &room_name,
                ))
            }) {
                Ok(()) => {
                    // Clear room from session context
                    state.set_session_context(Some(crate::lua::SessionContext {
                        agent_id: session.agent_id.clone(),
                        room_id: None,
                    }));

                    result.set("success", true)?;
                }
                Err(e) => {
                    result.set("success", false)?;
                    result.set("error", e.to_string())?;
                }
            }

            Ok(result)
        })?
    };
    tools.set("leave", leave_fn)?;

    // tools.go(direction) -> {success, room, error}
    let go_fn = {
        let state = state.clone();
        lua.create_function(move |lua, direction: String| {
            let result = lua.create_table()?;

            let shared = match state.shared_state() {
                Some(s) => s,
                None => {
                    result.set("success", false)?;
                    result.set("error", "no shared state")?;
                    return Ok(result);
                }
            };

            let session = match state.session_context() {
                Some(s) => s,
                None => {
                    result.set("success", false)?;
                    result.set("error", "no session context")?;
                    return Ok(result);
                }
            };

            // Look up agent name from agent_id
            let agent_name = match shared.db.get_agent(&session.agent_id).ok().flatten() {
                Some(a) => a.name,
                None => {
                    result.set("success", false)?;
                    result.set("error", "agent not found")?;
                    return Ok(result);
                }
            };

            // Look up room name from room_id
            let room_name = match session
                .room_id
                .as_ref()
                .and_then(|id| shared.db.get_room(id).ok().flatten())
                .map(|r| r.name)
            {
                Some(r) => r,
                None => {
                    result.set("success", false)?;
                    result.set("error", "not in a room")?;
                    return Ok(result);
                }
            };

            // Use ops::go
            match tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current().block_on(crate::ops::go(
                    &shared,
                    &agent_name,
                    &room_name,
                    &direction,
                ))
            }) {
                Ok(room_summary) => {
                    // Look up room_id from room_name
                    let room_id = shared
                        .db
                        .get_room_by_name(&room_summary.name)
                        .ok()
                        .flatten()
                        .map(|r| r.id);

                    // Update session context with new room
                    state.set_session_context(Some(crate::lua::SessionContext {
                        agent_id: session.agent_id.clone(),
                        room_id,
                    }));

                    result.set("success", true)?;
                    let room_table = lua.create_table()?;
                    room_table.set("name", room_summary.name)?;
                    if let Some(desc) = room_summary.description {
                        room_table.set("description", desc)?;
                    }
                    if let Some(vibe) = room_summary.vibe {
                        room_table.set("vibe", vibe)?;
                    }
                    result.set("room", room_table)?;
                }
                Err(e) => {
                    result.set("success", false)?;
                    result.set("error", e.to_string())?;
                }
            }

            Ok(result)
        })?
    };
    tools.set("go", go_fn)?;

    // tools.dig(direction, target_room, bidirectional?) -> {success, reverse, error}
    let dig_fn =
        {
            let state = state.clone();
            lua.create_function(
            move |lua, (direction, target_room, _bidirectional): (String, String, Option<bool>)| {
                let result = lua.create_table()?;

                let shared = match state.shared_state() {
                    Some(s) => s,
                    None => {
                        result.set("success", false)?;
                        result.set("error", "no shared state")?;
                        return Ok(result);
                    }
                };

                let session = match state.session_context() {
                    Some(s) => s,
                    None => {
                        result.set("success", false)?;
                        result.set("error", "no session context")?;
                        return Ok(result);
                    }
                };

                // Look up room name from room_id
                let room_name = match session.room_id.as_ref()
                    .and_then(|id| shared.db.get_room(id).ok().flatten())
                    .map(|r| r.name)
                {
                    Some(r) => r,
                    None => {
                        result.set("success", false)?;
                        result.set("error", "not in a room")?;
                        return Ok(result);
                    }
                };

                // Use ops::dig (always creates bidirectional)
                match tokio::task::block_in_place(|| {
                    tokio::runtime::Handle::current().block_on(crate::ops::dig(
                        &shared,
                        &room_name,
                        &direction,
                        &target_room,
                    ))
                }) {
                    Ok(reverse) => {
                        result.set("success", true)?;
                        result.set("reverse", reverse)?;
                    }
                    Err(e) => {
                        result.set("success", false)?;
                        result.set("error", e.to_string())?;
                    }
                }

                Ok(result)
            },
        )?
        };
    tools.set("dig", dig_fn)?;

    // tools.set_vibe(text) -> {success, error}
    let set_vibe_fn = {
        let state = state.clone();
        lua.create_function(move |lua, text: String| {
            let result = lua.create_table()?;

            let shared = match state.shared_state() {
                Some(s) => s,
                None => {
                    result.set("success", false)?;
                    result.set("error", "no shared state")?;
                    return Ok(result);
                }
            };

            let session = match state.session_context() {
                Some(s) => s,
                None => {
                    result.set("success", false)?;
                    result.set("error", "no session context")?;
                    return Ok(result);
                }
            };

            // Look up room name from room_id
            let room_name = match session
                .room_id
                .as_ref()
                .and_then(|id| shared.db.get_room(id).ok().flatten())
                .map(|r| r.name)
            {
                Some(r) => r,
                None => {
                    result.set("success", false)?;
                    result.set("error", "not in a room")?;
                    return Ok(result);
                }
            };

            // Use ops::set_vibe
            match tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current()
                    .block_on(crate::ops::set_vibe(&shared, &room_name, &text))
            }) {
                Ok(()) => {
                    result.set("success", true)?;
                }
                Err(e) => {
                    result.set("success", false)?;
                    result.set("error", e.to_string())?;
                }
            }

            Ok(result)
        })?
    };
    tools.set("set_vibe", set_vibe_fn)?;

    // tools.prompts(target?) -> {prompts = [{name, content, priority}, ...]}

    // =========================================================================
    // DB Primitives (Phase 3) - Direct database access for Lua
    // =========================================================================

    // =========================================================================
    // Room mutation primitives (for MCP tools)
    // =========================================================================

    // Set as global
    lua.globals().set("tools", tools)?;

    Ok(())
}

/// Convert mlua::Value to serde_json::Value
pub fn lua_to_json(value: &Value) -> LuaResult<serde_json::Value> {
    match value {
        Value::Nil => Ok(serde_json::Value::Null),
        Value::Boolean(b) => Ok(serde_json::Value::Bool(*b)),
        Value::Integer(i) => Ok(serde_json::Value::Number((*i).into())),
        Value::Number(n) => Ok(serde_json::json!(*n)),
        Value::String(s) => Ok(serde_json::Value::String(s.to_str()?.to_string())),
        Value::Table(t) => {
            // Check if it's an array (sequential integer keys starting at 1)
            let mut is_array = true;
            let mut max_key = 0;
            for pair in t.clone().pairs::<Value, Value>() {
                let (k, _) = pair?;
                match k {
                    Value::Integer(i) if i > 0 => {
                        max_key = max_key.max(i as usize);
                    }
                    _ => {
                        is_array = false;
                        break;
                    }
                }
            }

            if is_array && max_key > 0 {
                let mut arr = Vec::with_capacity(max_key);
                for i in 1..=max_key {
                    let v: Value = t.get(i)?;
                    arr.push(lua_to_json(&v)?);
                }
                Ok(serde_json::Value::Array(arr))
            } else {
                let mut obj = serde_json::Map::new();
                for pair in t.clone().pairs::<String, Value>() {
                    let (k, v) = pair?;
                    obj.insert(k, lua_to_json(&v)?);
                }
                Ok(serde_json::Value::Object(obj))
            }
        }
        _ => Ok(serde_json::Value::Null), // Functions, userdata, etc. become null
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::db::Database;
    use crate::lua::LuaReloadSender;
    use crate::state::SharedState;
    use crate::world::World;
    use std::sync::Arc;
    use tokio::sync::RwLock;

    /// Reusable test fixture with real components (no mocks)
    struct TestInstance {
        shared_state: Arc<SharedState>,
        #[allow(dead_code)]
        db: Arc<Database>,
        world: Arc<RwLock<World>>,
    }

    impl TestInstance {
        fn new() -> anyhow::Result<Self> {
            let db = Arc::new(Database::open(":memory:")?);

            let world = Arc::new(RwLock::new(World::new()));

            let shared_state = Arc::new(SharedState {
                world: world.clone(),
                db: db.clone(),
                config: Config::default(),
                lua_reload: LuaReloadSender::new(),
            });

            Ok(Self {
                shared_state,
                db,
                world,
            })
        }
        /// Create room with optional vibe
        async fn create_room(&self, name: &str, vibe: Option<&str>) {
            // Create in memory world
            let mut world = self.world.write().await;
            world.create_room(name.to_string());
            if let Some(v) = vibe {
                if let Some(room) = world.get_room_mut(name) {
                    room.context.vibe = Some(v.to_string());
                }
            }
            // Also create in database so room_id lookups work
            drop(world);
            let _ = self.db.create_room(name, None);
        }

        /// Add chat message to room's buffer
        async fn add_message(&self, room: &str, sender: &str, content: &str) {
            use crate::db::rows::Row;

            // Get or create buffer
            if let Ok(buffer) = self.db.get_or_create_room_buffer(room) {
                // Get or create agent
                if let Ok(agent) = self.db.get_or_create_human_agent(sender) {
                    let mut row = Row::message(&buffer.id, &agent.id, content, false);
                    let _ = self.db.append_row(&mut row);
                }
            }
        }

        /// Get a SessionContext for this instance
        fn session_context(&self, room: &str) -> SessionContext {
            let room_id = self.db.get_room_by_name(room).ok().flatten().map(|r| r.id);
            // Get or create agent for test user
            let agent_id = self
                .db
                .get_or_create_human_agent("testuser")
                .map(|a| a.id)
                .unwrap_or_else(|_| "testuser".to_string());
            SessionContext { agent_id, room_id }
        }

        /// Create a configured LuaToolState with shared_state and session_context
        fn lua_tool_state(&self, room: &str) -> LuaToolState {
            let state = LuaToolState::new();
            state.set_shared_state(Some(self.shared_state.clone()));
            state.set_session_context(Some(self.session_context(room)));
            state
        }
    }

    #[test]
    fn test_notification_queue() {
        let state = LuaToolState::new();

        state.push_notification("Hello".to_string(), 5000);
        state.push_notification("World".to_string(), 3000);

        let notifications = state.drain_notifications();
        assert_eq!(notifications.len(), 2);
        assert_eq!(notifications[0].message, "Hello");
        assert_eq!(notifications[1].message, "World");

        // Queue should be empty now
        let empty = state.drain_notifications();
        assert!(empty.is_empty());
    }

    // =========================================================================
    // Phase 2: Utility Tool Tests
    // =========================================================================

    #[test]
    fn test_display_width() {
        let lua = Lua::new();
        let state = LuaToolState::new();
        register_tools(&lua, state).expect("should register tools");

        lua.load(
            r#"
            -- ASCII: 1 cell per char
            assert(tools.display_width("hello") == 5, "ASCII width")

            -- CJK: 2 cells per char (東京 = 2 chars, 4 cells)
            assert(tools.display_width("東京") == 4, "CJK width should be 4, got " .. tools.display_width("東京"))

            -- Mixed: "Hi東京" = 2 + 4 = 6 cells
            assert(tools.display_width("Hi東京") == 6, "mixed width")

            -- Emoji: typically 2 cells (implementation may vary)
            local emoji_width = tools.display_width("🎵")
            assert(emoji_width >= 1 and emoji_width <= 2, "emoji width should be 1-2")

            -- Empty string
            assert(tools.display_width("") == 0, "empty string")
        "#,
        )
        .exec()
        .expect("display_width should work");
    }

    #[test]
    fn test_bar_character_widths() {
        let lua = Lua::new();
        let state = LuaToolState::new();
        register_tools(&lua, state).expect("should register tools");

        let result: String = lua
            .load(
                r#"
            local w = tools.display_width
            local chars = {
                {"👤", "person"},
                {"🤖", "robot"},
                {"⚡", "lightning"},
                {"⚙", "gear"},
                {"⏱", "timer"},
                {"🌐", "globe"},
                {"⬢", "hexagon"},
                {"⚑", "flag"},
                {"◈", "diamond"},
                {"│", "pipe"},
                {"\u{E0B0}", "powerline_r"},  --
                {"\u{E0B2}", "powerline_l"},  --
                {"⠋", "braille"},
                {"↑", "arrow"},
                {" NOR ", "mode_text"},
                {"@atobey", "username"},
                {"⚡2/14", "mcp_status"},
            }
            local out = {}
            for _, pair in ipairs(chars) do
                local char, name = pair[1], pair[2]
                table.insert(out, string.format("%s: %q = %d", name, char, w(char)))
            end
            return table.concat(out, "\n")
        "#,
            )
            .eval()
            .expect("should get widths");

        println!("\n=== Bar Character Widths ===\n{}\n", result);
    }

    // =========================================================================
    // Phase 3: Session Context Tool Tests
    // =========================================================================

    #[test]
    fn test_current_user_without_context() {
        let lua = Lua::new();
        let state = LuaToolState::new();
        register_tools(&lua, state).expect("should register tools");

        lua.load(
            r#"
            local user = tools.current_user()
            assert(user == nil, "no session context should return nil")
        "#,
        )
        .exec()
        .expect("current_user without context should return nil");
    }

    #[tokio::test]
    async fn test_current_user_with_context() {
        let instance = TestInstance::new().expect("should create instance");
        instance.create_room("testroom", None).await;

        let lua = Lua::new();
        let state = LuaToolState::new();
        state.set_shared_state(Some(instance.shared_state.clone()));
        state.set_session_context(Some(instance.session_context("testroom")));
        register_tools(&lua, state).expect("should register tools");

        lua.load(
            r#"
            local user = tools.current_user()
            assert(user ~= nil, "should have user")
            assert(user.name == "testuser", "username should be testuser")
        "#,
        )
        .exec()
        .expect("current_user with context should work");
    }

    // =========================================================================
    // Phase 4: SharedState Data Tool Tests
    // =========================================================================

    #[test]
    fn test_history_without_shared_state() {
        let lua = Lua::new();
        let state = LuaToolState::new();
        register_tools(&lua, state).expect("should register tools");

        lua.load(
            r#"
            local messages = tools.history(10)
            assert(#messages == 0, "no shared state should return empty list")
        "#,
        )
        .exec()
        .expect("history without shared state should return empty");
    }

    #[test]
    fn test_history_with_shared_state() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let instance = TestInstance::new().expect("should create instance");

        rt.block_on(async {
            instance.create_room("testroom", Some("A test vibe")).await;
            instance
                .add_message("testroom", "alice", "Hello world")
                .await;
            instance.add_message("testroom", "bob", "Hi alice!").await;
        });

        let lua = Lua::new();
        let state = instance.lua_tool_state("testroom");
        register_tools(&lua, state).expect("should register tools");

        lua.load(
            r#"
            local messages = tools.history(10)
            assert(#messages == 2, "should have 2 messages, got " .. #messages)
            assert(messages[1].author == "alice", "first author should be alice")
            assert(messages[1].content == "Hello world", "first content")
            assert(messages[2].author == "bob", "second author should be bob")
        "#,
        )
        .exec()
        .expect("history with shared state should work");
    }

    #[test]
    fn test_rooms_without_shared_state() {
        let lua = Lua::new();
        let state = LuaToolState::new();
        register_tools(&lua, state).expect("should register tools");

        lua.load(
            r#"
            local rooms = tools.rooms()
            assert(#rooms == 0, "no shared state should return empty list")
        "#,
        )
        .exec()
        .expect("rooms without shared state should return empty");
    }

    #[test]
    fn test_rooms_with_shared_state() {
        // Create instance synchronously using tokio runtime block
        let rt = tokio::runtime::Runtime::new().unwrap();
        let instance = TestInstance::new().expect("should create instance");

        // Create rooms synchronously using blocking runtime
        rt.block_on(async {
            instance.create_room("room1", None).await;
            instance.create_room("room2", Some("A vibey room")).await;
        });

        // Now run Lua test outside the async context
        let lua = Lua::new();
        let state = instance.lua_tool_state("room1");
        register_tools(&lua, state).expect("should register tools");

        lua.load(
            r#"
            local rooms = tools.rooms()
            assert(#rooms == 2, "should have 2 rooms")
        "#,
        )
        .exec()
        .expect("rooms with shared state should work");
    }
}
