//! Tokens, one per Dashledge install. The helper stores only each token's SHA-256, so the
//! token itself exists once: in the pairing output, then in Dashledge's vault.
//!
//! `tokens.json` is written by the `pair` and `revoke` commands; the running service rereads it
//! when it changes, so a revoked token stops working at once. Last use is kept apart, in
//! `tokens-used.json`, which only the service writes.
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;
use subtle::ConstantTimeEq;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub name: String,
    /// Hex SHA-256 of the token.
    pub hash: String,
    pub created: u64,
}

pub const PREFIX: &str = "dlh_";

pub fn tokens_file(data_dir: &Path) -> PathBuf {
    data_dir.join("tokens.json")
}
fn used_file(data_dir: &Path) -> PathBuf {
    data_dir.join("tokens-used.json")
}

/// 256 random bits, URL-safe, with a prefix that makes a leaked token easy to recognize.
pub fn new_token() -> String {
    let bytes: [u8; 32] = rand::random();
    format!(
        "{PREFIX}{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    )
}

fn hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

pub fn valid_name(name: &str) -> bool {
    (1..=40).contains(&name.chars().count())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " ._-".contains(c))
        && name.trim() == name
}

pub fn read(data_dir: &Path) -> io::Result<Vec<Entry>> {
    match std::fs::read(tokens_file(data_dir)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "tokens.json didn't parse")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e),
    }
}

fn write(data_dir: &Path, entries: &[Entry]) -> io::Result<()> {
    crate::paths::ensure_private_dir(data_dir)?;
    crate::paths::write_private(&tokens_file(data_dir), &serde_json::to_vec_pretty(entries)?)
}

/// Adds a token named `name` and returns it. This is the only time it is ever shown.
pub fn add(data_dir: &Path, name: &str) -> io::Result<String> {
    if !valid_name(name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a name is 1–40 letters, digits, spaces, dots, dashes or underscores",
        ));
    }
    let mut entries = read(data_dir)?;
    if entries.iter().any(|e| e.name == name) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "a token with that name exists; revoke it first or pick another name",
        ));
    }
    let token = new_token();
    entries.push(Entry {
        name: name.into(),
        hash: hex::encode(hash(&token)),
        created: crate::now_ms(),
    });
    write(data_dir, &entries)?;
    Ok(token)
}

pub fn revoke(data_dir: &Path, name: &str) -> io::Result<bool> {
    let mut entries = read(data_dir)?;
    let before = entries.len();
    entries.retain(|e| e.name != name);
    if entries.len() == before {
        return Ok(false);
    }
    write(data_dir, &entries)?;
    Ok(true)
}

/// When each token was last used, as the service last saved it.
pub fn last_used(data_dir: &Path) -> HashMap<String, u64> {
    std::fs::read(used_file(data_dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// The service's view of the tokens.
pub struct Store {
    dir: PathBuf,
    state: Mutex<State>,
}

struct State {
    entries: Vec<([u8; 32], String)>,
    modified: Option<SystemTime>,
    used: HashMap<String, u64>,
    used_dirty: bool,
}

impl Store {
    pub fn open(dir: &Path) -> Store {
        let store = Store {
            dir: dir.into(),
            state: Mutex::new(State {
                entries: vec![],
                modified: None,
                used: last_used(dir),
                used_dirty: false,
            }),
        };
        store.reload_if_changed(&mut store.state.lock().unwrap());
        store
    }

    fn reload_if_changed(&self, state: &mut State) {
        let modified = std::fs::metadata(tokens_file(&self.dir))
            .and_then(|m| m.modified())
            .ok();
        if modified == state.modified && modified.is_some() {
            return;
        }
        // A file that can't be read or parsed leaves no token valid, rather than the old ones.
        state.entries = read(&self.dir)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|e| {
                let bytes: [u8; 32] = hex::decode(&e.hash).ok()?.try_into().ok()?;
                Some((bytes, e.name))
            })
            .collect();
        state.modified = modified;
    }

    /// The name of the token presented, if it is one of ours. Every stored hash is compared in
    /// constant time, so how long this takes says nothing about which ones came close.
    pub fn verify(&self, presented: &str) -> Option<String> {
        if !presented.starts_with(PREFIX) || presented.len() > 128 {
            return None;
        }
        let presented = hash(presented);
        let mut state = self.state.lock().unwrap();
        self.reload_if_changed(&mut state);
        let mut found = None;
        for (stored, name) in &state.entries {
            if bool::from(stored.ct_eq(&presented)) {
                found = Some(name.clone());
            }
        }
        if let Some(name) = &found {
            state.used.insert(name.clone(), crate::now_ms());
            state.used_dirty = true;
        }
        found
    }

    /// Saves last-use times, if any changed. The service calls this once a minute.
    pub fn save_used(&self) {
        let mut state = self.state.lock().unwrap();
        if !state.used_dirty {
            return;
        }
        let names: Vec<&String> = state.entries.iter().map(|(_, n)| n).collect();
        let used: HashMap<&String, &u64> = state
            .used
            .iter()
            .filter(|(n, _)| names.contains(n))
            .collect();
        if let Ok(bytes) = serde_json::to_vec(&used)
            && crate::paths::write_private(&used_file(&self.dir), &bytes).is_ok()
        {
            state.used_dirty = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_stored_as_a_hash_and_works_until_revoked() {
        let dir = tempfile::tempdir().unwrap();
        let token = add(dir.path(), "living room").unwrap();
        assert!(token.starts_with(PREFIX) && token.len() > 40);
        let file = std::fs::read_to_string(tokens_file(dir.path())).unwrap();
        assert!(
            !file.contains(&token[PREFIX.len()..]),
            "the token itself is never stored"
        );

        let store = Store::open(dir.path());
        assert_eq!(store.verify(&token).as_deref(), Some("living room"));
        assert_eq!(store.verify("dlh_wrong"), None);
        assert_eq!(store.verify(""), None);

        assert!(revoke(dir.path(), "living room").unwrap());
        // The service rereads the file when it changes; nudge the timestamp for coarse clocks.
        let f = std::fs::File::options()
            .append(true)
            .open(tokens_file(dir.path()))
            .unwrap();
        f.set_modified(SystemTime::now() + std::time::Duration::from_secs(2))
            .unwrap();
        assert_eq!(store.verify(&token), None, "a revoked token stops working");
    }

    #[test]
    fn names_are_checked_and_unique() {
        let dir = tempfile::tempdir().unwrap();
        assert!(add(dir.path(), "").is_err());
        assert!(add(dir.path(), "../etc").is_err());
        assert!(add(dir.path(), " padded").is_err());
        add(dir.path(), "desk").unwrap();
        assert_eq!(
            add(dir.path(), "desk").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(!revoke(dir.path(), "nobody").unwrap());
    }

    #[test]
    fn last_use_is_saved_for_listed_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let token = add(dir.path(), "desk").unwrap();
        let store = Store::open(dir.path());
        store.verify(&token);
        store.save_used();
        assert!(last_used(dir.path()).contains_key("desk"));
    }
}
