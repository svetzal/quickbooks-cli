// Replaces only the dbus-secret-service library root in the disposable replay.
// Keep the registry crate's error type so keyring decodes the original cause.
mod error;
use Error as ServiceError;
pub use error::Error;

#[path = "credential_store_fixture.rs"]
mod fixture;
#[path = "credential_store_provider.rs"]
mod provider;

pub use fixture::{ACCOUNT, MetadataRead, Record, SERVICE};
pub use provider::{Collection, EncryptionType, FakeProvider, Item, Session as SecretService};

pub struct SearchItemsResult<T> {
    pub locked: Vec<T>,
    pub unlocked: Vec<T>,
}

// Keyring also compiles APIs for named collections and editing item metadata.
// The CLI realm operations use the default collection and never call these.
impl SecretService {
    pub fn get_all_collections(&self) -> Result<Vec<Collection<'_>>, Error> {
        panic!("unexpected named collection lookup")
    }

    pub fn create_collection(&self, _: &str, _: &str) -> Result<Collection<'_>, Error> {
        panic!("unexpected named collection creation")
    }
}

impl Collection<'_> {
    pub fn get_label(&self) -> Result<String, Error> {
        panic!("unexpected collection label lookup")
    }
}

impl Item<'_> {
    pub fn set_attributes(&self, _: std::collections::HashMap<&str, &str>) -> Result<(), Error> {
        panic!("unexpected item attributes update")
    }

    pub fn set_label(&self, _: &str) -> Result<(), Error> {
        panic!("unexpected item label update")
    }
}
