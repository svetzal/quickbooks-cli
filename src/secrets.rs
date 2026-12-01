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
const CLIENT_SECRET: &str = "client-secret";
const ACCESS_TOKEN: &str = "access-token";
const REFRESH_TOKEN: &str = "refresh-token";
const REALM_ID: &str = "realm-id";

pub fn set_realm_id(value: &str) -> Result<()> {
    entry(REALM_ID)?.set_password(value)?;
    Ok(())
}

pub fn get_realm_id() -> Result<Option<String>> {
    optional(entry(REALM_ID)?.get_password())
}

pub fn set_client_secret(secret: &str) -> Result<()> {
    entry(CLIENT_SECRET)?.set_password(secret)?;
    Ok(())
}

pub fn get_client_secret() -> Result<String> {
    get_password(CLIENT_SECRET)
}

pub fn set_access_token(token: &str) -> Result<()> {
    entry(ACCESS_TOKEN)?.set_password(token)?;
    Ok(())
}

pub fn set_refresh_token(token: &str) -> Result<()> {
    entry(REFRESH_TOKEN)?.set_password(token)?;
    Ok(())
}

pub fn get_refresh_token() -> Result<String> {
    get_password(REFRESH_TOKEN)
}

pub fn has_refresh_token() -> Result<bool> {
    Ok(optional(entry(REFRESH_TOKEN)?.get_password())?.is_some())
}

pub fn delete_all() -> Result<()> {
    for account in [CLIENT_SECRET, ACCESS_TOKEN, REFRESH_TOKEN, REALM_ID] {
        optional(entry(account)?.delete_credential())?;
    }

    Ok(())
}

fn get_password(account: &str) -> Result<String> {
    let password = entry(account)?.get_password()?;
    Ok(password)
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
