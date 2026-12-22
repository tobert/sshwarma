//! Shared server state

use std::sync::Arc;
use tokio::sync::RwLock;

use crate::config::Config;
use crate::db::Database;
use crate::lua::LuaReloadSender;
use crate::world::World;

/// State shared by every connection
pub struct SharedState {
    pub world: Arc<RwLock<World>>,
    pub db: Arc<Database>,
    pub config: Config,
    /// Broadcast sender for Lua hot reload events
    pub lua_reload: LuaReloadSender,
}
