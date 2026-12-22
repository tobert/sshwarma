//! Shared server state

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

use crate::config::Config;
use crate::lua::LuaReloadSender;
use crate::village::Village;

/// State shared by every connection
pub struct SharedState {
    pub village: Village,
    pub online: Arc<Online>,
    /// Counts changes to the world, so screens know when to redraw
    pub changed: Arc<watch::Sender<u64>>,
    pub config: Config,
    /// Broadcast sender for Lua hot reload events
    pub lua_reload: LuaReloadSender,
}

impl SharedState {
    pub fn new(village: Village, config: Config, lua_reload: LuaReloadSender) -> Self {
        Self {
            village,
            online: Arc::default(),
            changed: Arc::new(watch::Sender::new(0)),
            config,
            lua_reload,
        }
    }

    /// Count this actor as connected until the returned value is dropped
    pub fn connect(&self, actor_id: &str) -> Connected {
        let mut sessions = self.online.sessions();
        *sessions.entry(actor_id.to_string()).or_default() += 1;
        drop(sessions);
        self.changed.send_modify(|count| *count += 1);
        Connected {
            actor_id: actor_id.to_string(),
            online: self.online.clone(),
            changed: self.changed.clone(),
        }
    }
}

/// How many sessions each actor has open. Someone with two terminals leaves with the last one.
#[derive(Default)]
pub struct Online {
    sessions: Mutex<HashMap<String, usize>>,
}

impl Online {
    pub fn is_here(&self, actor_id: &str) -> bool {
        self.sessions().contains_key(actor_id)
    }

    fn sessions(&self) -> std::sync::MutexGuard<'_, HashMap<String, usize>> {
        // The map is whole between any two statements that use it, so poisoning means nothing
        self.sessions.lock().unwrap_or_else(|err| err.into_inner())
    }
}

/// One open session. Dropping it, however the connection ended, is what ends it.
pub struct Connected {
    actor_id: String,
    online: Arc<Online>,
    changed: Arc<watch::Sender<u64>>,
}

impl Drop for Connected {
    fn drop(&mut self) {
        let mut sessions = self.online.sessions();
        if let Some(count) = sessions.get_mut(&self.actor_id) {
            *count -= 1;
            if *count == 0 {
                sessions.remove(&self.actor_id);
            }
        }
        drop(sessions);
        self.changed.send_modify(|count| *count += 1);
    }
}
