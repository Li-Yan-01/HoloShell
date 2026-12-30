//! Passwords and key passphrases, kept in the operating system keychain.

use std::sync::LazyLock;

use keyring_core::{Entry, Error as KeyringError};

use crate::{Error, Result};

const SERVICE: &str = "openTerminal";

/// The keychain of this system, opened on first use: Keychain Services on
/// macOS, the Credential Manager on Windows, the Secret Service elsewhere.
static KEYCHAIN: LazyLock<std::result::Result<(), String>> = LazyLock::new(|| {
    #[cfg(target_os = "macos")]
    let store = apple_native_keyring_store::keychain::Store::new();
    #[cfg(target_os = "windows")]
    let store = windows_native_keyring_store::Store::new();
    #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
    let store = zbus_secret_service_keyring_store::Store::new();
    keyring_core::set_default_store(store.map_err(|e| e.to_string())?);
    Ok(())
});

fn entry(host_id: &str) -> Result<Entry> {
    KEYCHAIN.clone().map_err(Error::Keyring)?;
    Entry::new(SERVICE, host_id).map_err(|e| Error::Keyring(e.to_string()))
}

pub fn set(host_id: &str, secret: &str) -> Result<()> {
    entry(host_id)?
        .set_password(secret)
        .map_err(|e| Error::Keyring(e.to_string()))
}

pub fn get(host_id: &str) -> Result<Option<String>> {
    match entry(host_id)?.get_password() {
        Ok(secret) => Ok(Some(secret)),
        Err(KeyringError::NoEntry) => Ok(None),
        Err(e) => Err(Error::Keyring(e.to_string())),
    }
}

pub fn delete(host_id: &str) -> Result<()> {
    match entry(host_id)?.delete_credential() {
        Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
        Err(e) => Err(Error::Keyring(e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes to the real keychain, so it runs only when asked for:
    /// `cargo test -p openterminal-core keychain -- --ignored`.
    #[test]
    #[ignore = "uses the system keychain"]
    fn keychain_round_trip() {
        let id = format!("test-{}", uuid::Uuid::new_v4());
        assert_eq!(get(&id).unwrap(), None);
        set(&id, "s3cret 密码").unwrap();
        assert_eq!(get(&id).unwrap().as_deref(), Some("s3cret 密码"));
        delete(&id).unwrap();
        assert_eq!(get(&id).unwrap(), None);
        // Deleting what is not there is not an error.
        delete(&id).unwrap();
    }
}
