//! SSH public keys: the only way to log in.
//!
//! A key belongs to one name and a name may have many keys. Creating a name and adding a key to an
//! existing name are separate operations, so a typo cannot hand someone else's name to a stranger.

use anyhow::{bail, Context, Result};
use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};
use russh::keys::{HashAlg, PublicKey};

use super::agents::{Agent, AgentKind};
use super::Database;

/// A stored public key
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyInfo {
    pub fingerprint: String,
    pub key: String,
    pub comment: String,
}

/// What a request to add keys changed
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeysAdded {
    pub added: Vec<String>,
    pub already_there: Vec<String>,
}

/// Parse one public key per line, as in a `.pub` file or `github.com/<user>.keys`.
/// Blank lines and `#` comments are skipped. One bad line fails the whole text.
pub fn parse_public_keys(text: &str) -> Result<Vec<PublicKey>> {
    if text.contains("PRIVATE KEY") {
        bail!("that is a PRIVATE key: its owner should stop using it and send the .pub file");
    }
    let keys = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            PublicKey::from_openssh(line).with_context(|| {
                format!("not a public key (each must be on one line, unwrapped): {line:?}")
            })
        })
        .collect::<Result<Vec<_>>>()?;
    if keys.is_empty() {
        bail!("no public key given");
    }
    Ok(keys)
}

/// SHA256 fingerprint, as `ssh-keygen -l` prints it
pub fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

fn check_name(name: &str) -> Result<()> {
    let ok = (1..=32).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if !ok {
        bail!("name {name:?} must be 1-32 of a-z, 0-9, '-' and '_', starting with a letter");
    }
    Ok(())
}

fn find_person(tx: &Transaction, name: &str) -> Result<Option<String>> {
    let found: Option<(String, String)> = tx
        .query_row(
            "SELECT id, agent_kind FROM agents WHERE name = ?1",
            params![name],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match found {
        Some((_, kind)) if kind != AgentKind::Human.as_str() => {
            bail!("{name} is a {kind}, not a person")
        }
        other => Ok(other.map(|(id, _)| id)),
    }
}

fn key_owner(tx: &Transaction, fingerprint: &str) -> Result<Option<String>> {
    Ok(tx
        .query_row(
            "SELECT a.name FROM ssh_keys k JOIN agents a ON a.id = k.agent_id
             WHERE k.fingerprint = ?1",
            params![fingerprint],
            |row| row.get(0),
        )
        .optional()?)
}

fn insert_keys(
    tx: &Transaction,
    agent_id: &str,
    name: &str,
    keys: &[PublicKey],
) -> Result<KeysAdded> {
    let mut result = KeysAdded {
        added: vec![],
        already_there: vec![],
    };
    for key in keys {
        let print = fingerprint(key);
        match key_owner(tx, &print)? {
            Some(owner) if owner == name => result.already_there.push(print),
            Some(owner) => bail!("key {print} already belongs to {owner}"),
            None => {
                tx.execute(
                    "INSERT INTO ssh_keys (fingerprint, agent_id, public_key, comment, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        print,
                        agent_id,
                        key.to_openssh()?,
                        key.comment().as_str_lossy(),
                        chrono::Utc::now().timestamp_millis()
                    ],
                )
                .context("failed to store key")?;
                result.added.push(print);
            }
        }
    }
    Ok(result)
}

impl Database {
    /// Create a person with their first keys. Fails if the name is taken, unless it already has
    /// every one of these keys, so a setup script can safely run twice.
    pub fn add_person(&self, name: &str, keys: &[PublicKey]) -> Result<KeysAdded> {
        check_name(name)?;
        if keys.is_empty() {
            bail!("a person needs at least one key");
        }
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = match find_person(&tx, name)? {
            Some(id) => {
                let result = insert_keys(&tx, &id, name, keys)?;
                if !result.added.is_empty() {
                    bail!("{name} already exists; use add-key to give them another key");
                }
                result
            }
            None => {
                let agent = Agent::new(name, AgentKind::Human);
                Self::insert_agent_on(&tx, &agent)?;
                insert_keys(&tx, &agent.id, name, keys)?
            }
        };
        tx.commit()?;
        Ok(result)
    }

    /// Add keys to a person who already exists
    pub fn add_keys(&self, name: &str, keys: &[PublicKey]) -> Result<KeysAdded> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(id) = find_person(&tx, name)? else {
            bail!("no person named {name}; use add to create them");
        };
        let result = insert_keys(&tx, &id, name, keys)?;
        tx.commit()?;
        Ok(result)
    }

    /// The name a key logs in as
    pub fn name_for_key(&self, key: &PublicKey) -> Result<Option<String>> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        key_owner(&tx, &fingerprint(key))
    }

    /// Remove one key by its SHA256 fingerprint. Returns false if it was not stored.
    pub fn remove_key(&self, fingerprint: &str) -> Result<bool> {
        let removed = self.conn()?.execute(
            "DELETE FROM ssh_keys WHERE fingerprint = ?1",
            params![fingerprint],
        )?;
        Ok(removed > 0)
    }

    /// Remove every key of a person. Their name stays taken, because what they made refers to it.
    pub fn lock_out(&self, name: &str) -> Result<usize> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(id) = find_person(&tx, name)? else {
            bail!("no person named {name}");
        };
        let removed = tx.execute("DELETE FROM ssh_keys WHERE agent_id = ?1", params![id])?;
        tx.commit()?;
        Ok(removed)
    }

    /// Keys of a person, oldest first
    pub fn list_keys_for_user(&self, name: &str) -> Result<Vec<KeyInfo>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT k.fingerprint, k.public_key, k.comment FROM ssh_keys k
             JOIN agents a ON a.id = k.agent_id WHERE a.name = ?1 ORDER BY k.created_at, k.rowid",
        )?;
        let keys = stmt
            .query_map(params![name], |row| {
                Ok(KeyInfo {
                    fingerprint: row.get(0)?,
                    key: row.get(1)?,
                    comment: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEB";
    const B: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgIC";

    fn keys(text: &str) -> Vec<PublicKey> {
        parse_public_keys(text).expect("valid keys")
    }

    #[test]
    fn a_name_cannot_be_taken_over_by_adding_it_again() -> Result<()> {
        let db = Database::in_memory()?;
        db.add_person("fern", &keys(A))?;

        assert!(db.add_person("fern", &keys(B)).is_err());
        assert_eq!(db.name_for_key(&keys(B)[0])?, None);
        assert_eq!(db.name_for_key(&keys(A)[0])?.as_deref(), Some("fern"));

        let again = db.add_person("fern", &keys(A))?;
        assert!(again.added.is_empty());
        Ok(())
    }

    #[test]
    fn a_key_belongs_to_one_name_whatever_its_comment() -> Result<()> {
        let db = Database::in_memory()?;
        db.add_person("fern", &keys(&format!("{A} fern@laptop")))?;

        let err = db
            .add_person("moss", &keys(&format!("{B}\n{A} other")))
            .expect_err("key is taken");
        assert!(err.to_string().contains("belongs to fern"), "{err}");
        assert!(db.get_agent_by_name("moss")?.is_none(), "nothing half-made");
        assert_eq!(db.name_for_key(&keys(B)[0])?, None);
        Ok(())
    }

    #[test]
    fn locking_out_removes_keys_and_keeps_the_name() -> Result<()> {
        let db = Database::in_memory()?;
        db.add_person("fern", &keys(&format!("{A}\n{B}")))?;

        assert_eq!(db.lock_out("fern")?, 2);
        assert_eq!(db.name_for_key(&keys(A)[0])?, None);
        assert!(db.add_person("fern", &keys(A)).is_err());
        db.add_keys("fern", &keys(A))?;
        assert_eq!(db.name_for_key(&keys(A)[0])?.as_deref(), Some("fern"));
        Ok(())
    }

    #[test]
    fn bad_input_is_refused() {
        for text in [
            "",
            "# only a comment",
            "hello",
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5\nAAAAIAEB",
            &format!("{A}\nnot a key"),
            "-----BEGIN OPENSSH PRIVATE KEY-----",
        ] {
            assert!(parse_public_keys(text).is_err(), "{text:?}");
        }
        let db = Database::in_memory().expect("db");
        for name in ["", "Amy", "two words", "-x", "a/b", "аmy"] {
            assert!(db.add_person(name, &keys(A)).is_err(), "{name:?}");
        }
        assert!(db.add_keys("nobody", &keys(A)).is_err());
    }
}
