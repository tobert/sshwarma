//! SSH public keys: the only way to log in.
//!
//! A key belongs to one name and a name may have many keys. Creating a name and adding a key to an
//! existing name are separate operations, so a typo cannot hand someone else's name to a stranger.

use anyhow::{bail, Context, Result};
use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};
use russh::keys::{HashAlg, PublicKey};

use super::{find_actor, insert_room, new_id, now_ms, room_named, Village, GREEN, LANE};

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

/// Someone who can log in
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub name: String,
    pub agent_of: Option<String>,
    pub is_admin: bool,
    pub keys: i64,
}

fn key_owner(tx: &Transaction, fingerprint: &str) -> Result<Option<String>> {
    Ok(tx
        .query_row(
            "SELECT a.name FROM ssh_keys k JOIN actors a ON a.id = k.actor_id
             WHERE k.fingerprint = ?1",
            params![fingerprint],
            |row| row.get(0),
        )
        .optional()?)
}

fn insert_keys(
    tx: &Transaction,
    actor_id: &str,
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
                    "INSERT INTO ssh_keys (fingerprint, actor_id, public_key, comment, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        print,
                        actor_id,
                        key.to_openssh()?,
                        key.comment().as_str_lossy(),
                        now_ms()
                    ],
                )
                .context("failed to store key")?;
                result.added.push(print);
            }
        }
    }
    Ok(result)
}

/// Create an actor with a home. The home has a door to the green, and the lane one to it.
fn insert_actor(tx: &Transaction, name: &str, person_id: Option<&str>) -> Result<String> {
    let room_name = format!("{name}'s room");
    if room_named(tx, &room_name)?.is_some() {
        bail!("there is already a room called {room_name:?}");
    }
    let id = new_id();
    let home = insert_room(tx, &room_name, Some(&id), "")?;
    tx.execute(
        "INSERT INTO actors (id, name, person_id, home_id, place_id, created_at)
         VALUES (?1, ?2, ?3, ?4, ?4, ?5)",
        params![id, name, person_id, home, now_ms()],
    )?;
    tx.execute(
        "INSERT INTO exits (room_id, direction, to_id) SELECT ?1, 'out', id FROM rooms WHERE name = ?2",
        params![home, GREEN],
    )?;
    tx.execute(
        "INSERT INTO exits (room_id, direction, to_id) SELECT id, ?1, ?2 FROM rooms WHERE name = ?3",
        params![name, home, LANE],
    )?;
    Ok(id)
}

impl Village {
    /// Create a person with their first keys. Fails if the name is taken, unless it already has
    /// every one of these keys, so a setup script can safely run twice.
    pub fn add_person(&self, name: &str, keys: &[PublicKey]) -> Result<KeysAdded> {
        self.add_actor(name, None, keys)
    }

    /// Create an agent that a person answers for, with its first keys. Safe to run twice.
    pub fn add_agent(&self, name: &str, person: &str, keys: &[PublicKey]) -> Result<KeysAdded> {
        self.add_actor(name, Some(person), keys)
    }

    fn add_actor(&self, name: &str, person: Option<&str>, keys: &[PublicKey]) -> Result<KeysAdded> {
        check_name(name)?;
        if keys.is_empty() {
            bail!("{name} needs at least one key");
        }
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let person_id = match person {
            None => None,
            Some(person) => match find_actor(&tx, person)? {
                Some(actor) if actor.person_id.is_none() => Some(actor.id),
                Some(_) => bail!("{person} is an agent; a person has to answer for {name}"),
                None => bail!("no person named {person}"),
            },
        };
        let result = match find_actor(&tx, name)? {
            Some(actor) if actor.person_id != person_id => {
                bail!("{name} already exists, and is not the same kind of player")
            }
            Some(actor) => {
                let result = insert_keys(&tx, &actor.id, name, keys)?;
                if !result.added.is_empty() {
                    bail!("{name} already exists; use add-key to give them another key");
                }
                result
            }
            None => {
                let id = insert_actor(&tx, name, person_id.as_deref())?;
                insert_keys(&tx, &id, name, keys)?
            }
        };
        tx.commit()?;
        Ok(result)
    }

    /// Add keys to a person or agent who already exists
    pub fn add_keys(&self, name: &str, keys: &[PublicKey]) -> Result<KeysAdded> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(actor) = find_actor(&tx, name)? else {
            bail!("nobody is named {name}; use add to create them");
        };
        let result = insert_keys(&tx, &actor.id, &actor.name, keys)?;
        tx.commit()?;
        Ok(result)
    }

    /// Admins look after the shared rooms
    pub fn set_admin(&self, name: &str, is_admin: bool) -> Result<()> {
        let changed = self.conn()?.execute(
            "UPDATE actors SET is_admin = ?2 WHERE name = ?1 AND person_id IS NULL",
            params![name, is_admin],
        )?;
        if changed == 0 {
            bail!("no person named {name}");
        }
        Ok(())
    }

    /// Everyone, people first
    pub fn accounts(&self) -> Result<Vec<Account>> {
        let conn = self.conn()?;
        let mut query = conn.prepare(
            "SELECT a.name, p.name, a.is_admin,
                    (SELECT count(*) FROM ssh_keys k WHERE k.actor_id = a.id)
             FROM actors a LEFT JOIN actors p ON p.id = a.person_id
             ORDER BY a.person_id IS NOT NULL, a.name",
        )?;
        let accounts = query.query_map([], |row| {
            Ok(Account {
                name: row.get(0)?,
                agent_of: row.get(1)?,
                is_admin: row.get(2)?,
                keys: row.get(3)?,
            })
        })?;
        Ok(accounts.collect::<rusqlite::Result<_>>()?)
    }

    /// The id of whoever a key logs in as
    pub fn actor_for_key(&self, key: &PublicKey) -> Result<Option<String>> {
        Ok(self
            .conn()?
            .query_row(
                "SELECT actor_id FROM ssh_keys WHERE fingerprint = ?1",
                params![fingerprint(key)],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Remove one key by its SHA256 fingerprint. Returns false if it was not stored.
    pub fn remove_key(&self, fingerprint: &str) -> Result<bool> {
        let removed = self.conn()?.execute(
            "DELETE FROM ssh_keys WHERE fingerprint = ?1",
            params![fingerprint],
        )?;
        Ok(removed > 0)
    }

    /// Remove every key of a person or agent. Their name stays taken, because what they made
    /// refers to it.
    pub fn lock_out(&self, name: &str) -> Result<usize> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(actor) = find_actor(&tx, name)? else {
            bail!("nobody is named {name}");
        };
        let removed = tx.execute(
            "DELETE FROM ssh_keys WHERE actor_id = ?1",
            params![actor.id],
        )?;
        tx.commit()?;
        Ok(removed)
    }

    /// Someone's keys, oldest first
    pub fn keys_of(&self, name: &str) -> Result<Vec<KeyInfo>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT k.fingerprint, k.public_key, k.comment FROM ssh_keys k
             JOIN actors a ON a.id = k.actor_id WHERE a.name = ?1 ORDER BY k.created_at, k.rowid",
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

    fn name(db: &Village, key: &str) -> Result<Option<String>> {
        let id = db.actor_for_key(&keys(key)[0])?;
        id.map(|id| Ok(db.actor(&id)?.name)).transpose()
    }

    #[test]
    fn an_agent_has_one_person_who_answers_for_it() -> Result<()> {
        let db = Village::in_memory()?;
        assert!(db.add_agent("robin", "fern", &keys(B)).is_err(), "no fern");
        db.add_person("fern", &keys(A))?;
        db.add_agent("robin", "fern", &keys(B))?;
        assert!(db.add_agent("robin", "fern", &keys(B))?.added.is_empty());
        assert!(db.add_person("robin", &keys(B)).is_err());
        assert!(db.add_agent("wren", "robin", &keys(B)).is_err());
        assert_eq!(db.accounts()?[1].agent_of.as_deref(), Some("fern"));
        Ok(())
    }

    #[test]
    fn a_name_cannot_be_taken_over_by_adding_it_again() -> Result<()> {
        let db = Village::in_memory()?;
        db.add_person("fern", &keys(A))?;

        assert!(db.add_person("fern", &keys(B)).is_err());
        assert_eq!(name(&db, B)?, None);
        assert_eq!(name(&db, A)?.as_deref(), Some("fern"));

        let again = db.add_person("fern", &keys(A))?;
        assert!(again.added.is_empty());
        Ok(())
    }

    #[test]
    fn a_key_belongs_to_one_name_whatever_its_comment() -> Result<()> {
        let db = Village::in_memory()?;
        db.add_person("fern", &keys(&format!("{A} fern@laptop")))?;

        let err = db
            .add_person("moss", &keys(&format!("{B}\n{A} other")))
            .expect_err("key is taken");
        assert!(err.to_string().contains("belongs to fern"), "{err}");
        assert!(db.accounts()?.len() == 1, "nothing half-made");
        assert_eq!(name(&db, B)?, None);
        Ok(())
    }

    #[test]
    fn locking_out_removes_keys_and_keeps_the_name() -> Result<()> {
        let db = Village::in_memory()?;
        db.add_person("fern", &keys(&format!("{A}\n{B}")))?;

        assert_eq!(db.lock_out("fern")?, 2);
        assert_eq!(name(&db, A)?, None);
        assert!(db.add_person("fern", &keys(A)).is_err());
        db.add_keys("fern", &keys(A))?;
        assert_eq!(name(&db, A)?.as_deref(), Some("fern"));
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
        let db = Village::in_memory().expect("db");
        for name in ["", "Amy", "two words", "-x", "a/b", "аmy"] {
            assert!(db.add_person(name, &keys(A)).is_err(), "{name:?}");
        }
        assert!(db.add_keys("nobody", &keys(A)).is_err());
    }
}
