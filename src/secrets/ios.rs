use anyhow::Result;
use keyring_core::Error;
use security_framework::{
    base::Error as SecurityError,
    passwords::{delete_generic_password, get_generic_password, set_generic_password},
};

use super::SERVICE;

pub(super) struct Entry<'a>(&'a str);

pub(super) fn entry(account: &str) -> Result<Entry<'_>> {
    Ok(Entry(account))
}

impl Entry<'_> {
    pub(super) fn get_password(&self) -> Result<String> {
        let bytes = get_generic_password(SERVICE, self.0).map_err(storage_error)?;
        Ok(String::from_utf8(bytes).map_err(|error| Error::BadEncoding(error.into_bytes()))?)
    }

    pub(super) fn set_password(&self, value: &str) -> Result<()> {
        Ok(set_generic_password(SERVICE, self.0, value.as_bytes()).map_err(storage_error)?)
    }

    pub(super) fn delete_credential(&self) -> Result<()> {
        Ok(delete_generic_password(SERVICE, self.0).map_err(storage_error)?)
    }
}

fn storage_error(error: SecurityError) -> Error {
    match error.code() {
        -25291 | -25292 => Error::NoStorageAccess(Box::new(error)), // unavailable or read-only
        -25300 => Error::NoEntry,                                   // item not found
        _ => Error::PlatformFailure(Box::new(error)),
    }
}
