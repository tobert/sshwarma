//! Who can log in over SSH, checked with a real client against a real server.

use std::sync::Arc;

use anyhow::Result;
use russh::keys::{Algorithm, PrivateKey, PrivateKeyWithHashAlg, PublicKey};
use russh::{client, server::Server as _};
use tokio::net::TcpListener;
use tokio::sync::RwLock;

use sshwarma::config::Config;
use sshwarma::db::Database;
use sshwarma::llm::LlmClient;
use sshwarma::lua::LuaReloadSender;
use sshwarma::mcp::McpManager;
use sshwarma::model::ModelRegistry;
use sshwarma::ssh::SshServer;
use sshwarma::state::SharedState;
use sshwarma::world::World;

struct Client;

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(&mut self, _key: &PublicKey) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

fn new_key() -> PrivateKey {
    PrivateKey::random(&mut rand::rngs::OsRng, Algorithm::Ed25519).expect("generate key")
}

async fn start_server() -> Result<(Arc<Database>, std::net::SocketAddr)> {
    let db = Arc::new(Database::in_memory()?);
    db.bootstrap_world()?;
    let state = Arc::new(SharedState {
        world: Arc::new(RwLock::new(World::new())),
        db: db.clone(),
        config: Config::default(),
        llm: Arc::new(LlmClient::new()?),
        models: Arc::new(ModelRegistry::new()),
        mcp: Arc::new(McpManager::new()),
        lua_reload: LuaReloadSender::new(),
    });
    let config = Arc::new(russh::server::Config {
        keys: vec![new_key()],
        auth_rejection_time: std::time::Duration::ZERO,
        ..Default::default()
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move { SshServer { state }.run_on_socket(config, &listener).await });
    Ok((db, addr))
}

async fn can_log_in(addr: std::net::SocketAddr, user: &str, key: &PrivateKey) -> Result<bool> {
    let mut session = client::connect(Arc::new(client::Config::default()), addr, Client).await?;
    let key = PrivateKeyWithHashAlg::new(Arc::new(key.clone()), None);
    Ok(session.authenticate_publickey(user, key).await?.success())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_strangers_key_gets_nothing_and_changes_nothing() -> Result<()> {
    let (db, addr) = start_server().await?;
    let (amy, stranger) = (new_key(), new_key());
    db.add_person("amy", &[amy.public_key().clone()])?;

    assert!(!can_log_in(addr, "amy", &stranger).await?);
    assert!(!can_log_in(addr, "newcomer", &stranger).await?);

    assert!(can_log_in(addr, "amy", &amy).await?);
    assert_eq!(db.list_keys_for_user("amy")?.len(), 1);
    assert!(db.get_agent_by_name("newcomer")?.is_none());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn keys_added_or_removed_while_running_take_effect() -> Result<()> {
    let (db, addr) = start_server().await?;
    let (laptop, desktop) = (new_key(), new_key());
    db.add_person("fern", &[laptop.public_key().clone()])?;
    assert!(!can_log_in(addr, "fern", &desktop).await?);

    db.add_keys("fern", &[desktop.public_key().clone()])?;
    assert!(can_log_in(addr, "fern", &laptop).await?);
    assert!(can_log_in(addr, "anything", &desktop).await?);

    assert!(db.remove_key(
        &laptop
            .public_key()
            .fingerprint(Default::default())
            .to_string()
    )?);
    assert!(!can_log_in(addr, "fern", &laptop).await?);
    assert!(can_log_in(addr, "fern", &desktop).await?);
    Ok(())
}
