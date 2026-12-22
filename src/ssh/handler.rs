//! SSH connection handler

use crate::db::keys::fingerprint;
use crate::lua::LuaRuntime;
use crate::ssh::screen::spawn_screen_refresh;
use crate::state::SharedState;
use crate::{lua::SessionContext, ops};
use anyhow::{Context, Result};
use russh::server::{self, ChannelOpenHandle, Msg, PublicKeyOffer, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId, Pty};
use std::sync::Arc;
use tokio::sync::{watch, Mutex};
use tracing::{info, warn};

/// Per-connection SSH handler
pub struct SshHandler {
    pub state: Arc<SharedState>,
    /// Whose key logged in
    pub username: Option<String>,
    /// Columns and rows. The screen task watches for changes.
    term_size: watch::Sender<(u16, u16)>,
    /// Also holds where this session is, in its session context
    pub lua_runtime: Option<Arc<Mutex<LuaRuntime>>>,
}

impl SshHandler {
    pub fn new(state: Arc<SharedState>) -> Self {
        Self {
            state,
            username: None,
            term_size: watch::Sender::new((80, 24)),
            lua_runtime: None,
        }
    }

    // =========================================================================
    // Lua Helper Methods
    // =========================================================================

    /// Execute a closure with the Lua runtime locked.
    ///
    /// Returns None if no Lua runtime is available.
    pub async fn with_lua<F, R>(&self, f: F) -> Option<R>
    where
        F: FnOnce(&LuaRuntime) -> R,
    {
        let lua_runtime = self.lua_runtime.as_ref()?;
        let lua = lua_runtime.lock().await;
        Some(f(&lua))
    }

    /// The name of the room this session is in
    pub async fn current_room(&self) -> Option<String> {
        self.with_lua(|lua| lua.tool_state().current_room_name())
            .await
            .flatten()
    }

    /// Mark a UI region as dirty for redraw.
    pub async fn mark_dirty(&self, tag: &str) {
        self.with_lua(|lua| lua.tool_state().mark_dirty(tag)).await;
    }

    /// Push a notification to the UI.
    pub async fn push_notification(&self, msg: impl Into<String>, duration_ms: i64) {
        let msg = msg.into();
        self.with_lua(|lua| lua.tool_state().push_notification(msg, duration_ms))
            .await;
    }

    /// Push an error notification to the UI.
    pub async fn push_error(&self, msg: impl Into<String>) {
        let msg = msg.into();
        self.with_lua(|lua| {
            lua.tool_state().push_notification_with_level(
                msg,
                5000,
                crate::lua::NotificationLevel::Error,
            )
        })
        .await;
    }

    // =========================================================================
    // Other Methods
    // =========================================================================

    /// Initialize session after authentication
    pub async fn init_session(&mut self, username: &str) -> Result<()> {
        self.username = Some(username.to_string());

        // Create Lua runtime (automatically loads user-specific script)
        let runtime = LuaRuntime::new_for_user(Some(username))?;

        // Set shared state so the tools table can reach the world
        runtime
            .tool_state()
            .set_shared_state(Some(self.state.clone()));

        let runtime = Arc::new(Mutex::new(runtime));
        self.lua_runtime = Some(runtime);

        Ok(())
    }

    /// Put this session in the lobby and say hello
    async fn arrive(&self) -> Result<()> {
        let username = self.username.as_deref().context("not logged in")?;
        let agent = self
            .state
            .db
            .get_agent_by_name(username)?
            .with_context(|| format!("agent not found: {username}"))?;
        let room = ops::arrive(&self.state, username).await?;
        let room_id = self.state.db.get_room_by_name(&room.name)?.map(|r| r.id);

        self.with_lua(|lua| {
            let state = lua.tool_state();
            state.set_session_context(Some(SessionContext {
                agent_id: agent.id,
                room_id,
            }));
            state.push_notification(format!("Welcome, {username}!"), 5000);
        })
        .await;
        Ok(())
    }

    /// Record the terminal's size
    fn resize(&self, columns: u32, rows: u32) {
        // Clients without a real terminal report 0x0, which leaves nothing to draw on
        if columns > 0 && rows > 0 {
            let clamp = |n: u32| n.min(MAX_TERMINAL_SIDE) as u16;
            self.term_size.send_replace((clamp(columns), clamp(rows)));
        }
    }
}

/// The client chooses its size and we allocate every cell, so keep it sane
const MAX_TERMINAL_SIDE: u32 = 1000;

/// Show the cursor and leave the alternate screen, so the terminal is as we found it
const RESTORE_TERMINAL: &str = "\x1b[?25h\x1b[?1049l";

impl SshHandler {
    /// End the session from our side. russh does not call `channel_close` for this.
    fn hang_up(&mut self, channel: ChannelId, session: &mut Session) {
        let _ = session.data(channel, RESTORE_TERMINAL);
        let _ = session.close(channel);
        self.depart();
    }

    /// This session is over, so take it out of its room. Safe to call twice.
    fn depart(&mut self) {
        let (Some(username), Some(lua_runtime)) = (self.username.take(), self.lua_runtime.take())
        else {
            return;
        };
        let state = self.state.clone();
        tokio::spawn(async move {
            let room = lua_runtime.lock().await.tool_state().current_room_name();
            if let Some(room) = room {
                ops::depart(&state, &username, &room).await;
            }
            info!(%username, "disconnected");
        });
    }
}

impl Drop for SshHandler {
    fn drop(&mut self) {
        self.depart();
    }
}

impl server::Handler for SshHandler {
    type Error = anyhow::Error;

    async fn auth_publickey_offered(
        &mut self,
        _user: &str,
        offer: PublicKeyOffer<'_>,
    ) -> Result<server::Auth, Self::Error> {
        match self.state.db.name_for_key(offer.public_key)? {
            Some(_) => Ok(server::Auth::Accept),
            None => {
                // The fingerprint lets an admin match a failed login to a key they were sent
                warn!(fingerprint = %fingerprint(offer.public_key), "unknown key refused");
                Ok(server::Auth::reject())
            }
        }
    }

    /// The key decides who this is. The SSH username is ignored.
    async fn auth_publickey(
        &mut self,
        _user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<server::Auth, Self::Error> {
        let Some(name) = self.state.db.name_for_key(key.public_key)? else {
            return Ok(server::Auth::reject());
        };
        self.init_session(&name)
            .await
            .with_context(|| format!("failed to start a session for {name}"))?;
        info!(%name, "authenticated");
        Ok(server::Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        info!(channel_id = ?channel.id(), "session channel opened");
        reply.accept().await;
        Ok(())
    }

    async fn pty_request(
        &mut self,
        _channel: ChannelId,
        _term: &str,
        col_width: u32,
        row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(Pty, u32)],
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.resize(col_width, row_height);
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        // Enter alternate screen buffer, clear it, and hide cursor
        // \x1b[?1049h = enter alternate screen buffer
        // \x1b[2J = clear entire screen
        // \x1b[H = cursor to home (0,0)
        // \x1b[?25l = hide cursor (screen refresh will show it at input position)
        let init_seq = "\x1b[?1049h\x1b[2J\x1b[H\x1b[?25l";
        let _ = session.data(channel, init_seq);

        self.arrive().await?;

        // Spawn screen refresh - Lua owns full terminal
        let Some(lua_rt) = self.lua_runtime.clone() else {
            tracing::error!("shell_request called without initialized lua runtime");
            return Ok(());
        };
        // Subscribe to hot reload events for this session
        let lua_reload_rx = self.state.lua_reload.subscribe();
        spawn_screen_refresh(
            session.handle(),
            channel,
            lua_rt,
            lua_reload_rx,
            self.term_size.subscribe(),
        );

        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        // Reject oversized input (4KB max per SSH data frame).
        // Normal typing and reasonable pastes are well under this limit.
        if data.len() > 4096 {
            tracing::warn!("Rejecting oversized input: {} bytes", data.len());
            return Ok(());
        }

        // Forward raw bytes to Lua for parsing - no fallback, fail visibly
        let Some(ref lua_runtime) = self.lua_runtime else {
            tracing::error!("No Lua runtime available for input handling");
            return Ok(());
        };

        let lua = lua_runtime.lock().await;
        match lua.call_on_input(data) {
            Ok(Some(action)) => {
                drop(lua); // Release lock before handling action
                self.handle_input_action(channel, session, action).await;
            }
            Ok(None) => {
                // No action needed, just mark input dirty for redraw
                lua.tool_state().mark_dirty("input");
            }
            Err(e) => {
                // Log error visibly - no silent fallback
                tracing::error!("Lua input handling failed: {}", e);
                lua.tool_state().push_notification_with_level(
                    format!("Input error: {}", e),
                    5000,
                    crate::lua::NotificationLevel::Error,
                );
            }
        }
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        _channel: ChannelId,
        col_width: u32,
        row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.resize(col_width, row_height);
        Ok(())
    }

    async fn channel_close(
        &mut self,
        _channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.depart();
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let _ = session.data(channel, RESTORE_TERMINAL);
        Ok(())
    }
}

impl SshHandler {
    /// Handle action from Lua input parser
    async fn handle_input_action(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
        action: crate::lua::InputAction,
    ) {
        use crate::lua::InputAction;

        match action {
            InputAction::None => {}

            InputAction::Redraw => {
                self.mark_dirty("input").await;
            }

            InputAction::Execute(line) => {
                if line.trim() == "/quit" {
                    self.hang_up(channel, session);
                    return;
                }

                if let Err(e) = self.process_input(channel, session, &line).await {
                    self.push_notification(format!("Error: {}", e), 5000).await;
                }

                self.mark_dirty("input").await;
                self.mark_dirty("chat").await;
            }

            InputAction::Tab => {
                // Tab completion TODO: rewrite in Lua
            }

            InputAction::ClearScreen => {
                self.mark_dirty("chat").await;
                self.mark_dirty("status").await;
                self.mark_dirty("input").await;
            }

            InputAction::Quit => {
                self.hang_up(channel, session);
            }

            InputAction::Escape | InputAction::PageUp | InputAction::PageDown => {
                // Navigation handled by Lua mode.lua
            }
        }
    }
}
