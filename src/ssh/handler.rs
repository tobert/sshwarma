//! SSH connection handler

use crate::lua::LuaRuntime;
use crate::lua::Session as Player;
use crate::mcp;
use crate::ssh::screen::spawn_screen_refresh;
use crate::state::{Connected, SharedState};
use crate::village::fingerprint;
use anyhow::{Context, Result};
use russh::server::{self, ChannelOpenHandle, Msg, PublicKeyOffer, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId, ChannelOpenFailure, Pty};
use std::sync::Arc;
use tokio::sync::{watch, Mutex};
use tracing::{info, warn};

/// Per-connection SSH handler
pub struct SshHandler {
    pub state: Arc<SharedState>,
    /// The id of whoever's key logged in
    pub actor_id: Option<String>,
    /// Until a terminal or MCP takes it. A connection gets one channel.
    channel: Option<Channel<Msg>>,
    channel_opened: bool,
    /// Shows them as here for as long as we hold it
    connected: Option<Connected>,
    /// Columns and rows. The screen task watches for changes.
    term_size: watch::Sender<(u16, u16)>,
    pub lua_runtime: Option<Arc<Mutex<LuaRuntime>>>,
}

impl SshHandler {
    pub fn new(state: Arc<SharedState>) -> Self {
        Self {
            state,
            actor_id: None,
            channel: None,
            channel_opened: false,
            connected: None,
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

    /// Show the player as here and say hello
    async fn arrive(&mut self) -> Result<()> {
        let actor_id = self.actor_id.clone().context("not logged in")?;
        let actor = self.state.village.actor(&actor_id)?;
        let news = self.state.village.unread(&actor_id)?;

        let runtime = LuaRuntime::new_for_user(Some(&actor.name))?;
        let tools = runtime.tool_state();
        tools.set_session(Player {
            state: self.state.clone(),
            actor_id: actor_id.clone(),
            started: std::time::Instant::now(),
        });
        let mut hello = format!("Welcome, {}!", actor.name);
        if news > 0 {
            hello.push_str(" Something happened while you were away: /news");
        }
        tools.push_notification(hello, 8000);

        self.lua_runtime = Some(Arc::new(Mutex::new(runtime)));
        self.connected = Some(self.state.connect(&actor_id));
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
        self.connected = None;
    }
}

impl server::Handler for SshHandler {
    type Error = anyhow::Error;

    async fn auth_publickey_offered(
        &mut self,
        _user: &str,
        offer: PublicKeyOffer<'_>,
    ) -> Result<server::Auth, Self::Error> {
        match self.state.village.actor_for_key(offer.public_key)? {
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
        self.actor_id = self.state.village.actor_for_key(key.public_key)?;
        let Some(id) = &self.actor_id else {
            return Ok(server::Auth::reject());
        };
        info!(name = %self.state.village.actor(id)?.name, "authenticated");
        Ok(server::Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        info!(channel_id = ?channel.id(), "session channel opened");
        if self.channel_opened {
            reply.reject(ChannelOpenFailure::ResourceShortage).await;
            return Ok(());
        }
        self.channel_opened = true;
        self.channel = Some(channel);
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
        // The terminal gets its input through `data`. Holding a channel nobody reads would block it.
        self.channel = None;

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
            self.state.changed.subscribe(),
        );

        Ok(())
    }

    /// `ssh -T host mcp`, the only command there is
    async fn exec_request(
        &mut self,
        channel: ChannelId,
        command: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if command != b"mcp" {
            let _ = session.channel_success(channel);
            let help =
                "The only command here is `mcp`, for agents. For a terminal, leave it out.\n";
            let _ = session.extended_data(channel, 1, help);
            let _ = session.exit_status_request(channel, 127);
            let _ = session.close(channel);
            return Ok(());
        }
        let (Some(actor_id), Some(stream)) = (self.actor_id.clone(), self.channel.take()) else {
            let _ = session.channel_failure(channel);
            return Ok(());
        };
        let _ = session.channel_success(channel);
        let state = self.state.clone();
        tokio::spawn(async move {
            if let Err(err) = mcp::serve(state, actor_id, stream.into_stream()).await {
                warn!("MCP session ended badly: {err:#}");
            }
        });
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
            return Ok(()); // MCP reads its own channel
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
        self.connected = None;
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
