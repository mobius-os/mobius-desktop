//! What the app remembers between launches:
//! - the mobius.you token, in the computer's keychain (Keychain on Mac, the
//!   Credential Manager on Windows, the Secret Service on Linux);
//! - plain preferences in its own data folder (`settings.json`): the
//!   account's name and email, the workspace list, the last workspace, and
//!   the window's position.

use std::{fs, path::PathBuf};

use serde::{de::DeserializeOwned, Serialize};
use serde_json::{Map, Value};

const KEYCHAIN_SERVICE: &str = "you.mobius.desktop";
const KEYCHAIN_ACCOUNT: &str = "mobius.you";

/// Where the token is kept. The real one is the keychain; tests use memory.
pub trait Vault: Send {
    fn load(&self) -> Option<String>;
    fn save(&self, token: &str) -> Result<(), String>;
    fn clear(&self);
}

pub struct Keychain;

impl Keychain {
    fn entry() -> keyring::Result<keyring::Entry> {
        keyring::Entry::new(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)
    }
}

impl Vault for Keychain {
    fn load(&self) -> Option<String> {
        Self::entry().and_then(|entry| entry.get_password()).ok().filter(|token| !token.is_empty())
    }

    fn save(&self, token: &str) -> Result<(), String> {
        Self::entry()
            .and_then(|entry| entry.set_password(token))
            .map_err(|_| "This computer has no keychain the app can use to keep you signed in.".to_string())
    }

    fn clear(&self) {
        if let Ok(entry) = Self::entry() {
            let _ = entry.delete_credential();
        }
    }
}

pub struct Store {
    settings_file: PathBuf,
    settings: Map<String, Value>,
    vault: Box<dyn Vault>,
    token: Option<String>,
}

impl Store {
    pub fn new(dir: PathBuf, vault: Box<dyn Vault>) -> Self {
        let settings_file = dir.join("settings.json");
        let settings = fs::read_to_string(&settings_file)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| match value {
                Value::Object(map) => Some(map),
                _ => None,
            })
            .unwrap_or_default();
        Self { settings_file, settings, vault, token: None }
    }

    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        self.settings.get(key).and_then(|value| serde_json::from_value(value.clone()).ok())
    }

    /// Saves `value` under `key`; None forgets it.
    pub fn set<T: Serialize>(&mut self, key: &str, value: Option<T>) {
        match value.and_then(|value| serde_json::to_value(value).ok()) {
            Some(Value::Null) | None => self.settings.remove(key),
            Some(value) => self.settings.insert(key.to_string(), value),
        };
        self.write();
    }

    fn write(&self) {
        let Some(dir) = self.settings_file.parent() else { return };
        let _ = fs::create_dir_all(dir);
        let temp = self.settings_file.with_extension(format!("{}.tmp", std::process::id()));
        let text = serde_json::to_string_pretty(&self.settings).unwrap_or_default();
        if write_private(&temp, &text).is_ok() {
            let _ = fs::rename(&temp, &self.settings_file);
        }
    }

    /// Reads the saved token once at startup; afterwards it is `token()`.
    pub fn load_token(&mut self) -> Option<String> {
        self.token = self.vault.load();
        self.token.clone()
    }

    pub fn token(&self) -> Option<String> {
        self.token.clone()
    }

    pub fn save_token(&mut self, token: &str) -> Result<(), String> {
        self.vault.save(token)?;
        self.token = Some(token.to_string());
        Ok(())
    }

    /// Forgets the token and everything about the account.
    pub fn clear_account(&mut self) {
        self.token = None;
        self.vault.clear();
        for key in ["account", "lastWorkspace", "workspaces"] {
            self.settings.remove(key);
        }
        self.write();
    }
}

#[cfg(unix)]
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let mut file = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    file.write_all(text.as_bytes())
}

#[cfg(not(unix))]
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    fs::write(path, text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Memory(Arc<Mutex<Option<String>>>);

    impl Vault for Memory {
        fn load(&self) -> Option<String> {
            self.0.lock().unwrap().clone()
        }
        fn save(&self, token: &str) -> Result<(), String> {
            *self.0.lock().unwrap() = Some(token.into());
            Ok(())
        }
        fn clear(&self) {
            *self.0.lock().unwrap() = None;
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mobius-desktop-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn settings_and_token_survive_a_restart() {
        let dir = temp_dir("restart");
        let vault = Memory::default();
        let mut store = Store::new(dir.clone(), Box::new(vault.clone()));
        store.set("lastWorkspace", Some("https://a.example/"));
        store.set("account", Some(serde_json::json!({ "name": "Sam" })));
        store.save_token("tok").unwrap();

        let mut again = Store::new(dir.clone(), Box::new(vault.clone()));
        assert_eq!(again.load_token().as_deref(), Some("tok"));
        assert_eq!(again.get::<String>("lastWorkspace").as_deref(), Some("https://a.example/"));
        again.set::<String>("lastWorkspace", None);
        assert_eq!(Store::new(dir.clone(), Box::new(vault)).get::<String>("lastWorkspace"), None);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn signing_out_forgets_the_account_but_keeps_the_window() {
        let dir = temp_dir("signout");
        let vault = Memory::default();
        let mut store = Store::new(dir.clone(), Box::new(vault.clone()));
        store.save_token("tok").unwrap();
        store.set("windowBounds", Some(serde_json::json!({ "width": 900 })));
        store.set("lastWorkspace", Some("https://a.example/"));
        store.clear_account();
        assert_eq!(store.token(), None);
        assert_eq!(vault.load(), None);
        let again = Store::new(dir.clone(), Box::new(vault));
        assert_eq!(again.get::<String>("lastWorkspace"), None);
        assert!(again.get::<Value>("windowBounds").is_some());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_damaged_settings_file_starts_fresh() {
        let dir = temp_dir("damaged");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("settings.json"), "{not json").unwrap();
        let store = Store::new(dir.clone(), Box::new(Memory::default()));
        assert_eq!(store.get::<String>("lastWorkspace"), None);
        let _ = fs::remove_dir_all(dir);
    }
}
