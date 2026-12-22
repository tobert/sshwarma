//! Server configuration

use std::net::SocketAddr;
/// Server configuration
#[derive(Clone)]
pub struct Config {
    /// SSH listen address
    pub listen_addr: SocketAddr,
    /// Path to server host key
    pub host_key_path: String,
    /// Path to sqlite database
    pub db_path: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen_addr: "0.0.0.0:2222".parse().unwrap(),
            host_key_path: "host_key".to_string(),
            db_path: "sshwarma.db".to_string(),
        }
    }
}

impl Config {
    /// Create config from environment variables with XDG defaults
    ///
    /// ## Environment Variables
    ///
    /// | Variable | Description | Default |
    /// |----------|-------------|---------|
    /// | `SSHWARMA_DB` | Database path | `~/.local/share/sshwarma/sshwarma.db` |
    /// | `SSHWARMA_HOST_KEY` | Host key path | `~/.local/share/sshwarma/host_key` |
    /// | `SSHWARMA_LISTEN_ADDR` | SSH listen addr | `0.0.0.0:2222` |
    pub fn from_env() -> Self {
        use crate::paths;

        let listen_addr = std::env::var("SSHWARMA_LISTEN_ADDR")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| "0.0.0.0:2222".parse().unwrap());

        Self {
            listen_addr,
            host_key_path: paths::host_key_path().to_string_lossy().into_owned(),
            db_path: paths::db_path().to_string_lossy().into_owned(),
        }
    }
}
