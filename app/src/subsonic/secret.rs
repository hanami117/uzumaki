//! The Subsonic password or API key in the OS credential store: the login Keychain on macOS,
//! the Secret Service (GNOME Keyring, KWallet) on Linux, Credential Manager on Windows. Never in
//! settings.json. One entry per server and account: service `Uzumaki Subsonic`, account
//! `<user>@<server URL>` (`apikey@<server URL>` for an API key).
//!
//! Calls block (the Secret Service is a D-Bus round trip, the Keychain may ask the user): run
//! them off the UI thread. Tests and headless runs keep secrets in memory (`use_memory_store`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Once, PoisonError};

use keyring_core::{CredentialStore, Entry, Error};

pub const SERVICE: &str = "Uzumaki Subsonic";

static INIT: Once = Once::new();
/// Tests and headless runs: secrets in memory only (`use_memory_store`).
static MEMORY: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

fn memory<R>(f: impl FnOnce(&mut HashMap<String, String>) -> R) -> Option<R> {
    MEMORY.lock().unwrap_or_else(PoisonError::into_inner).as_mut().map(f)
}

/// Sets the platform store as keyring-core's default, once.
fn init() {
    INIT.call_once(|| {
        match platform_store() {
            Ok(store) => keyring_core::set_default_store(store),
            Err(e) => eprintln!("uzumaki: no credential store: {e}"),
        }
    });
}

#[cfg(target_os = "macos")]
fn platform_store() -> Result<Arc<CredentialStore>, Error> {
    Ok(apple_native_keyring_store::keychain::Store::new()?)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn platform_store() -> Result<Arc<CredentialStore>, Error> {
    Ok(zbus_secret_service_keyring_store::Store::new()?)
}

#[cfg(windows)]
fn platform_store() -> Result<Arc<CredentialStore>, Error> {
    Ok(windows_native_keyring_store::Store::new()?)
}

/// Tests and headless runs: an in-memory store, never the user's Keychain.
#[cfg(test)]
pub fn use_memory_store() {
    MEMORY.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_with(HashMap::new);
}

/// The entry's account name for a server and user (`None` user: an API key).
pub fn account(url: &str, user: Option<&str>) -> String {
    format!("{}@{}", user.filter(|u| !u.is_empty()).unwrap_or("apikey"), super::client::normalize_url(url))
}

fn entry(account: &str) -> Result<Entry, String> {
    init();
    Entry::new(SERVICE, account).map_err(|e| e.to_string())
}

/// Saves (or replaces) the secret.
pub fn save(account: &str, secret: &str) -> Result<(), String> {
    if let Some(()) = memory(|m| {
        m.insert(account.to_string(), secret.to_string());
    }) {
        return Ok(());
    }
    entry(account)?.set_password(secret).map_err(|e| format!("Couldn't save to the {}: {e}", store_name()))
}

/// The secret, `Ok(None)` when there is none.
pub fn load(account: &str) -> Result<Option<String>, String> {
    if let Some(v) = memory(|m| m.get(account).cloned()) {
        return Ok(v);
    }
    match entry(account)?.get_password() {
        Ok(s) => Ok(Some(s)),
        Err(Error::NoEntry) => Ok(None),
        Err(e) => Err(format!("Couldn't read the {}: {e}", store_name())),
    }
}

/// Deletes the secret (nothing there is fine).
pub fn delete(account: &str) -> Result<(), String> {
    if memory(|m| m.remove(account)).is_some() {
        return Ok(());
    }
    match entry(account)?.delete_credential() {
        Ok(()) | Err(Error::NoEntry) => Ok(()),
        Err(e) => Err(format!("Couldn't delete from the {}: {e}", store_name())),
    }
}

/// The store's name for messages.
pub fn store_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "Keychain"
    } else if cfg!(windows) {
        "Credential Manager"
    } else {
        "system keyring"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_load_delete_in_memory() {
        use_memory_store();
        let a = account("http://h:4533/", Some("ann"));
        assert_eq!(a, "ann@http://h:4533");
        assert_eq!(account("h", None), "apikey@https://h");
        save(&a, "pw").unwrap();
        assert_eq!(load(&a).unwrap().as_deref(), Some("pw"));
        delete(&a).unwrap();
        delete(&a).unwrap();
    }

    /// The real store, with a clearly named test entry that is deleted afterwards. Run by hand:
    /// `cargo test -p uzumaki subsonic::secret::tests::real_store -- --ignored`.
    #[test]
    #[ignore]
    fn real_store() {
        init();
        let a = "uzumaki-subsonic-test@http://127.0.0.1:1";
        save(a, "throwaway").unwrap();
        assert_eq!(load(a).unwrap().as_deref(), Some("throwaway"));
        delete(a).unwrap();
        assert_eq!(load(a).unwrap(), None);
    }
}
