//! The `tools` table: everything our terminal Lua can ask of Rust.

use crate::lua::context::{build_notifications_table, NotificationLevel, PendingNotification};
use crate::lua::dirty::DirtyState;
use crate::state::SharedState;
use crate::village::Refusal;
use mlua::serde::SerializeOptions;
use mlua::{Lua, LuaSerdeExt, Result as LuaResult, Value};
use std::sync::Arc;

/// Whose session this is
#[derive(Clone)]
pub struct Session {
    pub state: Arc<SharedState>,
    pub actor_id: String,
    pub started: std::time::Instant,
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
    /// Pending notifications queue (Rust adds, Lua drains)
    pending_notifications: Arc<std::sync::RwLock<Vec<PendingNotification>>>,
    /// None until someone has logged in
    session: Arc<std::sync::RwLock<Option<Session>>>,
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
            pending_notifications: Arc::new(std::sync::RwLock::new(Vec::new())),
            session: Arc::default(),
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

    pub fn set_session(&self, session: Session) {
        if let Ok(mut guard) = self.session.write() {
            *guard = Some(session);
        }
        self.dirty.mark_many(["status", "chat", "input"]);
    }

    pub fn session(&self) -> Option<Session> {
        self.session.read().ok().and_then(|guard| guard.clone())
    }
}

impl Default for LuaToolState {
    fn default() -> Self {
        Self::new()
    }
}

/// Register all tool functions in the Lua state
///
/// Creates the global `tools` table.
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

    // tools.act(name, args) -> result, or nil and why not
    // Do anything a player can do, as this session's player. See src/actions.rs.
    let act_fn = {
        let state = state.clone();
        lua.create_function(move |lua, (name, args): (String, Option<Value>)| {
            let Some(session) = state.session() else {
                return Ok((Value::Nil, Some("not logged in".to_string())));
            };
            let args = match args {
                Some(args) => lua.from_value(args)?,
                None => serde_json::json!({}),
            };
            match crate::actions::perform(&session.state, &session.actor_id, &name, args) {
                Ok(result) => {
                    let options = SerializeOptions::new()
                        .serialize_none_to_null(false)
                        .serialize_unit_to_null(false);
                    Ok((lua.to_value_with(&result, options)?, None))
                }
                Err(err) => match err.downcast_ref::<Refusal>() {
                    Some(Refusal(why)) => Ok((Value::Nil, Some(why.clone()))),
                    None => {
                        tracing::error!(action = %name, "action failed: {err:#}");
                        Ok((Value::Nil, Some("something broke on our side".to_string())))
                    }
                },
            }
        })?
    };
    tools.set("act", act_fn)?;

    // tools.me() -> {name, minutes, news}, or nil before login
    let me_fn = {
        let state = state.clone();
        lua.create_function(move |lua, ()| {
            let Some(session) = state.session() else {
                return Ok(None);
            };
            let village = &session.state.village;
            let me = lua.create_table()?;
            let actor = village
                .actor(&session.actor_id)
                .map_err(mlua::Error::external)?;
            let news = village
                .unread(&session.actor_id)
                .map_err(mlua::Error::external)?;
            me.set("name", actor.name)?;
            me.set("minutes", session.started.elapsed().as_secs() / 60)?;
            me.set("news", news)?;
            Ok(Some(me))
        })?
    };
    tools.set("me", me_fn)?;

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
}
