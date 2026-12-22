//! The platform secret store. Nothing here depends on the rest of the CLI, so
//! `tools/credential-store-lab.sh` can build it alone against a real provider.
use anyhow::Result;
use keyring_core::Error;

#[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "openbsd"))]
pub(crate) mod secret_service;
#[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "openbsd"))]
use secret_service::entry;

#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "ios")]
use ios::entry;

const SERVICE: &str = "mojility-qbo-cli";

/// Named secrets that never reach a file, an argument or an error message.
pub trait SecretStore {
    fn get(&self, account: &str) -> Result<Option<String>>;
    fn set(&self, account: &str, value: &str) -> Result<()>;
    /// Succeeds when the entry is already absent.
    fn delete(&self, account: &str) -> Result<()>;
}

/// macOS or iOS Keychain, or the Secret Service on Linux and BSD.
pub struct PlatformStore;

impl SecretStore for PlatformStore {
    fn get(&self, account: &str) -> Result<Option<String>> {
        optional(entry(account)?.get_password())
    }

    fn set(&self, account: &str, value: &str) -> Result<()> {
        entry(account)?.set_password(value)?;
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<()> {
        optional(entry(account)?.delete_credential())?;
        Ok(())
    }
}

fn optional<T>(result: std::result::Result<T, impl Into<anyhow::Error>>) -> Result<Option<T>> {
    match result.map_err(Into::into) {
        Ok(value) => Ok(Some(value)),
        Err(error) if matches!(error.downcast_ref(), Some(Error::NoEntry)) => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(target_os = "macos")]
fn entry(account: &str) -> Result<keyring_core::Entry> {
    use apple_native_keyring_store::keychain::{Cred, MacKeychainDomain};

    Ok(Cred::build(MacKeychainDomain::User, SERVICE, account)?)
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd"
)))]
fn entry(account: &str) -> Result<keyring_core::Entry> {
    use std::sync::Arc;

    // The legacy fallback only held a password for the lifetime of each entry.
    let store: Arc<keyring_core::CredentialStore> = keyring_core::mock::Store::new()?;
    Ok(keyring_core::Entry::new_in_store(&store, SERVICE, account)?)
}

/// The names that `contracts/credential-store-v2.rs` calls. The same contract
/// runs against an older release, whose public functions these were, so entry
/// selection stays comparable although company entries are named differently.
#[cfg(any(
    credential_lab,
    all(
        test,
        any(target_os = "linux", target_os = "freebsd", target_os = "openbsd")
    )
))]
mod contract_names {
    use super::{PlatformStore, Result, SecretStore};

    const REALM_ID: &str = "realm-id";

    pub fn get_realm_id() -> Result<Option<String>> {
        PlatformStore.get(REALM_ID)
    }

    pub fn set_realm_id(value: &str) -> Result<()> {
        PlatformStore.set(REALM_ID, value)
    }

    pub fn delete_all() -> Result<()> {
        PlatformStore.delete(REALM_ID)
    }
}
#[cfg(any(
    credential_lab,
    all(
        test,
        any(target_os = "linux", target_os = "freebsd", target_os = "openbsd")
    )
))]
pub use contract_names::{delete_all, get_realm_id, set_realm_id};

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeMap,
    };

    #[derive(Default)]
    pub struct FakeSecrets {
        pub entries: RefCell<BTreeMap<String, String>>,
        pub refuse_writes: Cell<bool>,
        pub refuse_deletes: Cell<bool>,
    }

    impl SecretStore for FakeSecrets {
        fn get(&self, account: &str) -> Result<Option<String>> {
            Ok(self.entries.borrow().get(account).cloned())
        }

        fn set(&self, account: &str, value: &str) -> Result<()> {
            anyhow::ensure!(!self.refuse_writes.get(), "secret store locked");
            self.entries
                .borrow_mut()
                .insert(account.to_owned(), value.to_owned());
            Ok(())
        }

        fn delete(&self, account: &str) -> Result<()> {
            anyhow::ensure!(!self.refuse_deletes.get(), "secret store locked");
            self.entries.borrow_mut().remove(account);
            Ok(())
        }
    }
}
