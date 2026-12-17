//! Passwords never touch the database: they live in the Windows Credential Manager.

use crate::{MailError, Result};
use std::collections::HashMap;
use std::sync::Mutex;

pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>>;
    fn set(&self, key: &str, value: &str) -> Result<()>;
    fn delete(&self, key: &str) -> Result<()>;
}

pub fn account_key(email: &str) -> String {
    email.trim().to_lowercase()
}

pub struct CredentialManager {
    service: String,
}

impl CredentialManager {
    pub fn new(service: &str) -> Self {
        CredentialManager { service: service.into() }
    }
    fn entry(&self, key: &str) -> Result<keyring::Entry> {
        keyring::Entry::new(&self.service, key).map_err(err)
    }
}

fn err(e: keyring::Error) -> MailError {
    MailError::Invalid(format!("Windows Credential Manager: {e}"))
}

impl SecretStore for CredentialManager {
    fn get(&self, key: &str) -> Result<Option<String>> {
        match self.entry(key)?.get_password() {
            Ok(p) => Ok(Some(p)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(err(e)),
        }
    }
    fn set(&self, key: &str, value: &str) -> Result<()> {
        self.entry(key)?.set_password(value).map_err(err)
    }
    fn delete(&self, key: &str) -> Result<()> {
        match self.entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(err(e)),
        }
    }
}

#[derive(Default)]
pub struct MemorySecrets(Mutex<HashMap<String, String>>);

impl SecretStore for MemorySecrets {
    fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn set(&self, key: &str, value: &str) -> Result<()> {
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<()> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exercise(s: &dyn SecretStore) {
        let key = "unit-test";
        s.delete(key).unwrap();
        assert_eq!(s.get(key).unwrap(), None);
        s.set(key, "pä$$ wörd").unwrap();
        assert_eq!(s.get(key).unwrap().as_deref(), Some("pä$$ wörd"));
        s.set(key, "new").unwrap();
        assert_eq!(s.get(key).unwrap().as_deref(), Some("new"));
        s.delete(key).unwrap();
        s.delete(key).unwrap();
        assert_eq!(s.get(key).unwrap(), None);
    }

    #[test]
    fn memory() {
        exercise(&MemorySecrets::default());
    }

    #[test]
    fn windows_credential_manager() {
        exercise(&CredentialManager::new("MailForWindows-unit-test"));
    }
}
