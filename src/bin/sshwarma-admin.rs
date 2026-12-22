//! sshwarma-admin - manage who can log in. Works while the server is running.

use std::io::Read;

use anyhow::{bail, Context, Result};

use sshwarma::db::keys::{parse_public_keys, KeysAdded};
use sshwarma::db::Database;
use sshwarma::paths;

const USAGE: &str = r#"sshwarma-admin - manage who can log in (no restart needed)

  add <name> <key>        create a person with their first key
  add-key <name> <key>    give an existing person another key
  keys <name>             show a person's keys
  list                    show everyone
  remove-key <SHA256:..>  remove one key
  remove <name>           remove all of a person's keys; their name stays taken

<key> is the public key itself in quotes, a .pub file, or - to read stdin.
A file or stdin may hold several keys, one per line:

  sshwarma-admin add fern "ssh-ed25519 AAAAC3... fern@laptop"
  sshwarma-admin add-key fern ~/fern-desktop.pub
  curl -sf https://github.com/fern.keys | sshwarma-admin add fern -

Running the same add twice is safe. Any failure changes nothing and exits 1.
Removing a key stops new logins; it does not end a session that is already open.
SSHWARMA_DB overrides the database path."#;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();

    match args.as_slice() {
        [] | ["help" | "--help" | "-h"] => println!("{USAGE}"),
        ["add", name, key] => {
            let keys = parse_public_keys(&read_key(key)?)?;
            report(name, &open()?.add_person(name, &keys)?);
        }
        ["add-key", name, key] => {
            let keys = parse_public_keys(&read_key(key)?)?;
            report(name, &open()?.add_keys(name, &keys)?);
        }
        ["keys", name] => {
            for key in open()?.list_keys_for_user(name)? {
                println!("{} {}", key.fingerprint, key.comment);
            }
        }
        ["list"] => {
            for user in open()?.list_users()? {
                println!("{} ({} keys)", user.handle, user.key_count);
            }
        }
        ["remove-key", fingerprint] => {
            if !open()?.remove_key(fingerprint)? {
                bail!("no key with fingerprint {fingerprint}");
            }
            println!("removed {fingerprint}");
        }
        ["remove", name] => {
            let count = open()?.lock_out(name)?;
            println!("removed {count} keys from {name}");
        }
        _ => {
            eprintln!("{USAGE}");
            bail!("did not understand: {}", args.join(" "));
        }
    }
    Ok(())
}

fn open() -> Result<Database> {
    Database::open(paths::db_path()).context("failed to open database")
}

fn read_key(source: &str) -> Result<String> {
    if source == "-" {
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text)?;
        return Ok(text);
    }
    if source.contains(char::is_whitespace) && !std::path::Path::new(source).exists() {
        return Ok(source.to_string());
    }
    std::fs::read_to_string(source).with_context(|| format!("failed to read key file {source:?}"))
}

fn report(name: &str, result: &KeysAdded) {
    for fingerprint in &result.added {
        println!("{name}: added {fingerprint}");
    }
    for fingerprint in &result.already_there {
        println!("{name}: already has {fingerprint}");
    }
}
