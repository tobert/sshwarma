//! Input handling and command dispatch

use crate::actions;
use crate::interp::{self, Input};
use crate::village::Refusal;
use anyhow::{Context, Result};
use russh::server::Session;
use russh::ChannelId;
use serde_json::json;

use super::handler::SshHandler;

impl SshHandler {
    /// Process a complete line of input
    pub async fn process_input(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
        line: &str,
    ) -> Result<()> {
        let input = interp::parse(line);

        match input {
            Input::Empty => {}

            Input::Command { name, args } => {
                self.dispatch_command(channel, session, &name, &args)
                    .await?;
            }

            Input::Chat(message) => {
                self.handle_chat(&message).await?;
            }
        }

        Ok(())
    }

    async fn handle_chat(&mut self, message: &str) -> Result<()> {
        let actor_id = self.actor_id.as_deref().context("not logged in")?;
        let said = actions::perform(&self.state, actor_id, "say", json!({"text": message}));
        match said {
            Ok(_) => Ok(()),
            Err(err) if err.is::<Refusal>() => {
                self.push_error(err.to_string()).await;
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    /// Dispatch a slash command via Lua command system
    #[tracing::instrument(skip_all, fields(command = name))]
    async fn dispatch_command(
        &mut self,
        _channel: ChannelId,
        _session: &mut Session,
        name: &str,
        args: &str,
    ) -> Result<()> {
        let Some(ref lua_runtime) = self.lua_runtime else {
            tracing::error!("No Lua runtime available for command dispatch");
            return Ok(());
        };

        let lua = lua_runtime.lock().await;

        match lua.call_dispatch_command(name, args) {
            Ok(Some(cmd_result)) => {
                tracing::debug!(
                    mode = %cmd_result.mode,
                    text_len = cmd_result.text.len(),
                    "dispatch_command: result"
                );
                // Commands that display content use page.show() directly in Lua.
                // We only handle notification mode here.
                if !cmd_result.text.is_empty() && cmd_result.mode == "notification" {
                    lua.tool_state()
                        .push_notification(cmd_result.text.clone(), 10000);
                }
            }
            Ok(None) => {
                lua.tool_state()
                    .push_notification(format!("Unknown command: /{}", name), 5000);
            }
            Err(e) => {
                lua.tool_state().push_notification_with_level(
                    format!("Command error: {}", e),
                    5000,
                    crate::lua::NotificationLevel::Error,
                );
            }
        }

        Ok(())
    }
}
