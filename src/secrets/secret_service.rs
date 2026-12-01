use std::collections::HashMap;

use anyhow::Result;
use dbus_secret_service::Error as ServiceError;
use keyring_core::Error;

#[cfg(not(test))]
use dbus_secret_service::{EncryptionType, Item, SecretService as Session};

#[cfg(test)]
#[path = "../../contracts/credential-store-fixture.rs"]
mod fixture;
#[cfg(test)]
mod provider;
#[cfg(test)]
mod tests;
#[cfg(test)]
use dbus_secret_service::SearchItemsResult;
#[cfg(test)]
use provider::{EncryptionType, Item, Session};

use super::SERVICE;

type Attributes<'a> = HashMap<&'a str, &'a str>;

pub(super) struct Entry<'a>(&'a str);

pub(super) fn entry(account: &str) -> Result<Entry<'_>> {
    Ok(Entry(account))
}

impl Entry<'_> {
    pub(super) fn get_password(&self) -> Result<String> {
        let session = connect()?;
        let bytes = self
            .with_match(&session, |item| {
                Ok(item.get_secret().map_err(storage_error)?)
            })?
            .ok_or(Error::NoEntry)?;
        Ok(String::from_utf8(bytes).map_err(|error| Error::BadEncoding(error.into_bytes()))?)
    }

    pub(super) fn set_password(&self, value: &str) -> Result<()> {
        let session = connect()?;
        if self
            .with_match(&session, |item| {
                Ok(item
                    .set_secret(value.as_bytes(), "text/plain")
                    .map_err(storage_error)?)
            })?
            .is_some()
        {
            return Ok(());
        }

        // The original store let CreateItem attempt its own prompt when
        // the explicit collection unlock failed.
        let collection = session
            .get_default_collection()
            .and_then(|collection| {
                if collection.is_locked()? {
                    collection.unlock()?;
                }
                Ok(collection)
            })
            .or_else(|_| session.get_default_collection())
            .map_err(storage_error)?;
        let mut attributes = self.attributes();
        attributes.extend([("target", "default"), ("application", "rust-keyring")]);
        collection
            .create_item(
                &format!("{}@{SERVICE}:default", self.0),
                attributes,
                value.as_bytes(),
                true,
                "text/plain",
            )
            .map_err(platform_failure)?;
        Ok(())
    }

    pub(super) fn delete_credential(&self) -> Result<()> {
        let session = connect()?;
        self.with_match(&session, |item| Ok(item.delete().map_err(storage_error)?))?
            .ok_or(Error::NoEntry)?;
        Ok(())
    }

    fn attributes(&self) -> Attributes<'_> {
        HashMap::from([("service", SERVICE), ("username", self.0)])
    }

    fn with_match<T>(
        &self,
        session: &Session,
        operation: impl FnOnce(Item<'_>) -> Result<T>,
    ) -> Result<Option<T>> {
        let mut tagged = self.attributes();
        tagged.insert("target", "default");
        let found = session.search_items(tagged).map_err(storage_error)?;
        let matches = found
            .locked
            .into_iter()
            .map(|item| (item, true))
            .chain(found.unlocked.into_iter().map(|item| (item, false)));
        if let Some((item, locked)) = unique(matches)? {
            if locked {
                item.unlock().map_err(storage_error)?;
            }
            return operation(item).map(Some);
        }

        // Older entries can lack the target attribute. The fallback is local
        // to the default collection and matches service and username only.
        let collection = session.get_default_collection().map_err(storage_error)?;
        let found = collection
            .search_items(self.attributes())
            .map_err(storage_error)?;
        unique(found.into_iter().map(|item| (item, false)))?
            .map(|(item, _)| operation(item))
            .transpose()
    }
}

fn unique<'a>(
    mut matches: impl Iterator<Item = (Item<'a>, bool)>,
) -> Result<Option<(Item<'a>, bool)>> {
    let Some(first) = matches.next() else {
        return Ok(None);
    };
    let Some(second) = matches.next() else {
        return Ok(Some(first));
    };

    let candidates = [first, second]
        .into_iter()
        .chain(matches)
        .map(|(item, _)| {
            let attributes = item.get_attributes().map_err(storage_error)?;
            let label = item.get_label().map_err(storage_error)?;
            Ok(Candidate { label, attributes })
        })
        .collect::<Result<Vec<_>>>()?;
    Err(AmbiguousCredentials(candidates).into())
}

fn connect() -> Result<Session> {
    Ok(Session::connect(EncryptionType::Plain).map_err(platform_failure)?)
}

fn storage_error(error: ServiceError) -> Error {
    match error {
        ServiceError::Locked | ServiceError::NoResult | ServiceError::Prompt => {
            Error::NoStorageAccess(Box::new(error))
        }
        _ => platform_failure(error),
    }
}

fn platform_failure(error: ServiceError) -> Error {
    Error::PlatformFailure(Box::new(error))
}

#[derive(Debug)]
pub(crate) struct AmbiguousCredentials(pub(crate) Vec<Candidate>);

pub(crate) struct Candidate {
    pub(crate) label: String,
    pub(crate) attributes: HashMap<String, String>,
}

impl std::fmt::Debug for Candidate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Candidate")
            .field("label", &self.label)
            .field("attributes", &self.attributes)
            .finish()
    }
}

impl std::fmt::Display for AmbiguousCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Entry is matched by {} credentials: {:?}",
            self.0.len(),
            self.0
        )
    }
}

impl std::error::Error for AmbiguousCredentials {}
