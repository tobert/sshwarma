//! Real SSH clients against a real server: who can log in, and what a person can do in the terminal.

use std::sync::Arc;

use anyhow::Result;
use russh::keys::{Algorithm, PrivateKey, PrivateKeyWithHashAlg, PublicKey};
use russh::{client, server::Server as _};
use sshwarma::{
    config::Config, lua::LuaReloadSender, ssh::SshServer, state::SharedState, village::Village,
};
use tokio::net::TcpListener;

struct Client;

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

fn new_key() -> PrivateKey {
    PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).expect("generate key")
}

async fn start_server() -> Result<(Arc<SharedState>, std::net::SocketAddr)> {
    let state = Arc::new(SharedState::new(
        Village::in_memory()?,
        Config::default(),
        LuaReloadSender::new(),
    ));
    let config = Arc::new(russh::server::Config {
        keys: vec![new_key()],
        auth_rejection_time: std::time::Duration::ZERO,
        ..Default::default()
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let mut server = SshServer {
        state: state.clone(),
    };
    tokio::spawn(async move { server.run_on_socket(config, &listener).await });
    Ok((state, addr))
}

/// A logged-in person at an 80x24 terminal
struct Player {
    channel: russh::Channel<client::Msg>,
    _session: client::Handle<Client>,
    seen: String,
    /// What the server sent, with its control codes
    raw: String,
}

impl Player {
    async fn log_in(addr: std::net::SocketAddr, key: &PrivateKey) -> Result<Self> {
        let mut session =
            client::connect(Arc::new(client::Config::default()), addr, Client).await?;
        let key = PrivateKeyWithHashAlg::new(Arc::new(key.clone()), None);
        assert!(session.authenticate_publickey("x", key).await?.success());
        let channel = session.channel_open_session().await?;
        channel
            .request_pty(false, "xterm-256color", 80, 24, 0, 0, &[])
            .await?;
        channel.request_shell(false).await?;
        Ok(Self {
            channel,
            _session: session,
            seen: String::new(),
            raw: String::new(),
        })
    }

    /// Type a line, press enter, and wait for the screen to show `expected`
    async fn enter(&mut self, line: &str, expected: &str) -> Result<()> {
        self.seen.clear();
        self.channel.data(format!("{line}\r").as_bytes()).await?;
        self.sees(expected).await
    }

    /// Wait for these exact bytes, control codes included
    async fn reads(&mut self, expected: &str) -> Result<()> {
        self.wait_for(expected, |player| &player.raw).await
    }

    /// Go back from a page to the chat
    async fn leave_page(&mut self) -> Result<()> {
        Ok(self.channel.data(&b"\x1b"[..]).await?)
    }

    async fn sees(&mut self, expected: &str) -> Result<()> {
        self.wait_for(expected, |player| &player.seen).await
    }

    async fn wait_for(&mut self, expected: &str, output: fn(&Self) -> &str) -> Result<()> {
        let found = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !output(self).contains(expected) {
                match self.channel.wait().await {
                    Some(russh::ChannelMsg::Data { data }) => {
                        let text = String::from_utf8_lossy(&data);
                        self.raw.push_str(&text);
                        self.seen.push_str(&without_ansi(&text));
                    }
                    Some(_) => {}
                    None => return false,
                }
            }
            true
        })
        .await;
        anyhow::ensure!(
            matches!(found, Ok(true)),
            "never saw {expected:?}; saw: {}",
            self.seen
        );
        Ok(())
    }
}

fn without_ansi(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // CSI sequence: skip '[' and parameters, up to the final letter
            chars.by_ref().find(|c| c.is_ascii_alphabetic());
        } else {
            out.push(c);
        }
    }
    out
}

async fn can_log_in(addr: std::net::SocketAddr, user: &str, key: &PrivateKey) -> Result<bool> {
    let mut session = client::connect(Arc::new(client::Config::default()), addr, Client).await?;
    let key = PrivateKeyWithHashAlg::new(Arc::new(key.clone()), None);
    Ok(session.authenticate_publickey(user, key).await?.success())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_strangers_key_gets_nothing_and_changes_nothing() -> Result<()> {
    let (state, addr) = start_server().await?;
    let village = &state.village;
    let (amy, stranger) = (new_key(), new_key());
    village.add_person("amy", &[amy.public_key().clone()])?;

    assert!(!can_log_in(addr, "amy", &stranger).await?);
    assert!(!can_log_in(addr, "newcomer", &stranger).await?);

    assert!(can_log_in(addr, "amy", &amy).await?);
    assert_eq!(village.keys_of("amy")?.len(), 1);
    assert_eq!(village.accounts()?.len(), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn keys_added_or_removed_while_running_take_effect() -> Result<()> {
    let (state, addr) = start_server().await?;
    let village = &state.village;
    let (laptop, desktop) = (new_key(), new_key());
    village.add_person("fern", &[laptop.public_key().clone()])?;
    assert!(!can_log_in(addr, "fern", &desktop).await?);

    village.add_keys("fern", &[desktop.public_key().clone()])?;
    assert!(can_log_in(addr, "fern", &laptop).await?);
    assert!(can_log_in(addr, "anything", &desktop).await?);

    assert!(village.remove_key(
        &laptop
            .public_key()
            .fingerprint(Default::default())
            .to_string()
    )?);
    assert!(!can_log_in(addr, "fern", &laptop).await?);
    assert!(can_log_in(addr, "fern", &desktop).await?);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn two_people_talk_build_and_move() -> Result<()> {
    let (state, addr) = start_server().await?;
    let village = &state.village;
    let (fern_key, moss_key) = (new_key(), new_key());
    village.add_person("fern", &[fern_key.public_key().clone()])?;
    village.add_person("moss", &[moss_key.public_key().clone()])?;

    let mut fern = Player::log_in(addr, &fern_key).await?;
    fern.sees("Welcome, fern!").await?;
    let mut moss = Player::log_in(addr, &moss_key).await?;
    moss.sees("Welcome, moss!").await?;

    // Everyone wakes at home and can walk out to the village
    fern.enter("/describe here: Ferns, mostly.", "Done.")
        .await?;
    fern.enter("/look", "(written by fern)").await?;
    fern.enter("/go out", "worn to paths").await?;
    moss.enter("/go the green", "fern is here").await?;
    fern.enter("anyone about?", "anyone about?").await?;
    moss.leave_page().await?;
    moss.sees("anyone about?").await?;

    // Things move, and rules come back as plain words
    fern.enter("/go fern", "Ferns, mostly.").await?;
    fern.enter("/make paper lantern: It hums.", "Made: paper lantern")
        .await?;
    moss.enter("/go fern", "Things: paper lantern").await?;
    moss.enter("/take paper lantern", "that is not for taking")
        .await?;
    moss.enter("/describe here: Moss.", "only its owner")
        .await?;
    fern.enter("/offer paper lantern", "Visitors may take")
        .await?;
    moss.enter("/take paper lantern", "Taken").await?;
    moss.enter("/look paper lantern", "It hums.").await?;
    moss.enter("/go atlantis", "Exits here: out").await?;

    moss.enter("/write fern: Thank you!", "waiting for them")
        .await?;
    fern.enter("/news", "A letter from moss").await?;

    fern.enter("/nosuch", "Unknown command: /nosuch").await?;
    fern.enter("/give lantern", "Usage: /give").await?;
    fern.enter("/help", "Just type to talk").await?;
    Ok(())
}

/// Wait for exactly these people and agents to be connected
async fn online(state: &SharedState, expected: &[&str]) -> Result<()> {
    let mut here: Vec<String> = Vec::new();
    for _ in 0..100 {
        here.clear();
        for account in state.village.accounts()? {
            let key = &state.village.keys_of(&account.name)?[0].key;
            let id = state
                .village
                .actor_for_key(&PublicKey::from_openssh(key)?)?;
            if state.online.is_here(&id.expect("their key")) {
                here.push(account.name);
            }
        }
        if here == expected {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    anyhow::bail!("expected {expected:?} to be online, found {here:?}")
}

#[tokio::test(flavor = "multi_thread")]
async fn you_are_here_until_your_last_terminal_closes() -> Result<()> {
    let (state, addr) = start_server().await?;
    let (fern_key, moss_key) = (new_key(), new_key());
    state
        .village
        .add_person("fern", &[fern_key.public_key().clone()])?;
    state
        .village
        .add_person("moss", &[moss_key.public_key().clone()])?;

    let mut fern = Player::log_in(addr, &fern_key).await?;
    fern.sees("Welcome, fern!").await?;
    let mut moss_laptop = Player::log_in(addr, &moss_key).await?;
    moss_laptop.sees("Welcome, moss!").await?;
    let mut moss_desktop = Player::log_in(addr, &moss_key).await?;
    moss_desktop.sees("Welcome, moss!").await?;
    online(&state, &["fern", "moss"]).await?;

    // Closing fern's only terminal proves disconnects are noticed at all
    drop(moss_laptop);
    drop(fern);
    online(&state, &["moss"]).await?;

    moss_desktop.channel.data(&b"/quit\r"[..]).await?;
    moss_desktop.reads("\x1b[?1049l").await?; // gives the terminal back as it was
    online(&state, &[]).await
}

#[tokio::test(flavor = "multi_thread")]
async fn resizing_the_terminal_redraws_at_the_new_size() -> Result<()> {
    let (state, addr) = start_server().await?;
    let key = new_key();
    state
        .village
        .add_person("fern", &[key.public_key().clone()])?;
    let mut fern = Player::log_in(addr, &key).await?;
    fern.sees("Welcome, fern!").await?;
    assert!(!fern.raw.contains("\x1b[40;"), "drew below a 24-row screen");

    fern.channel.window_change(100, 40, 0, 0).await?;
    fern.reads("\x1b[40;").await
}
