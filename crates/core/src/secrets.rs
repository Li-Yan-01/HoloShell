//! Passwords and key passphrases, kept in the operating system keychain.

use keyring::{Entry, Error as KeyringError};

use crate::{Error, Result};

const SERVICE: &str = "openTerminal";

fn entry(host_id: &str) -> Result<Entry> {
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
