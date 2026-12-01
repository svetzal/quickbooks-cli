use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    marker::PhantomData,
};

use dbus_secret_service::SearchItemsResult;

use super::{Attributes, ServiceError};

#[path = "../../../contracts/credential-store-v2.rs"]
mod contract;
use contract::{ACCOUNT, Candidate, Fixture, MetadataFaults, MetadataRead, Record, SERVICE};

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

#[derive(Default)]
struct State {
    next_id: usize,
    records: Vec<Record>,
    locked_items: HashSet<String>,
    lock_new_items_outside_default: bool,
    default_collection_missing: bool,
    default_collection_locked: bool,
    failure: Option<(&'static str, ServiceError)>,
}

fn fail_next(operation: &'static str, error: ServiceError) {
    STATE.with_borrow_mut(|state| state.failure = Some((operation, error)));
}

fn check(operation: &str) -> Result<(), ServiceError> {
    STATE.with_borrow_mut(|state| {
        if let Some((name, _)) = &state.failure
            && *name == operation
            && let Some((_, error)) = state.failure.take()
        {
            return Err(error);
        }
        Ok(())
    })
}

// Drop the per-thread provider state even if a test fails after mutating it.
struct FakeProvider;

impl Drop for FakeProvider {
    fn drop(&mut self) {
        STATE.with_borrow_mut(|state| *state = State::default());
    }
}

impl Fixture for FakeProvider {
    fn seed(&self, collection: &'static str, target: Option<&str>, value: &str) -> Record {
        let label = format!("Synthetic {value} label");
        let mut attributes = HashMap::from([
            ("service", SERVICE),
            ("username", ACCOUNT),
            ("fixture", value),
        ]);
        attributes.extend(target.map(|target| ("target", target)));
        insert(collection, &label, attributes, value)
    }

    fn records(&self) -> Vec<Record> {
        STATE.with_borrow(|state| state.records.clone())
    }

    fn candidates(&self, error: &anyhow::Error) -> Vec<Candidate> {
        error
            .downcast_ref::<super::AmbiguousCredentials>()
            .unwrap_or_else(|| panic!("expected candidate metadata, got {error}"))
            .0
            .iter()
            .map(|candidate| (candidate.label.clone(), candidate.attributes.clone()))
            .collect()
    }
}

impl MetadataFaults for FakeProvider {
    fn inject_failure(&self, read: MetadataRead) {
        match read {
            MetadataRead::Attributes => fail_next("attributes", ServiceError::Locked),
            MetadataRead::Label => fail_next("label", ServiceError::Prompt),
        }
    }

    fn assert_storage_error(&self, error: &anyhow::Error, read: MetadataRead) {
        let Some(keyring_core::Error::NoStorageAccess(cause)) = error.downcast_ref() else {
            panic!("expected storage access error reading {read:?}, got {error}");
        };
        assert!(
            matches!(
                (read, cause.downcast_ref()),
                (MetadataRead::Attributes, Some(ServiceError::Locked))
                    | (MetadataRead::Label, Some(ServiceError::Prompt))
            ),
            "unexpected provider cause reading {read:?}: {cause}"
        );
    }
}

fn insert(
    collection: &'static str,
    label: &str,
    attributes: Attributes<'_>,
    value: &str,
) -> Record {
    STATE.with_borrow_mut(|state| {
        let record = Record {
            id: state.next_id.to_string(),
            collection,
            value: value.into(),
            label: label.into(),
            attributes: attributes
                .into_iter()
                .map(|(key, value)| (key.into(), value.into()))
                .collect(),
        };
        state.next_id += 1;
        if state.lock_new_items_outside_default && collection == "other" {
            state.locked_items.insert(record.id.clone());
        }
        state.records.push(record.clone());
        record
    })
}

// The production crate omits DH when built without crypto features. The
// provider double still accepts the negotiation request and rejects DH.
pub(super) enum EncryptionType {
    Plain,
    Dh,
}

pub(super) struct Session;
pub(super) struct Collection;

pub(super) struct Item<'a> {
    id: String,
    session: PhantomData<&'a Session>,
}

impl Session {
    pub(super) fn connect(mode: EncryptionType) -> Result<Self, ServiceError> {
        check("connect")?;
        match mode {
            EncryptionType::Plain => Ok(Self),
            EncryptionType::Dh => Err(ServiceError::Unavailable),
        }
    }

    pub(super) fn search_items(
        &self,
        attributes: Attributes<'_>,
    ) -> Result<SearchItemsResult<Item<'_>>, ServiceError> {
        check("service search")?;
        let (locked, unlocked) = search(None, attributes)
            .into_iter()
            .partition(|item| STATE.with_borrow(|state| state.locked_items.contains(&item.id)));
        Ok(SearchItemsResult { locked, unlocked })
    }

    pub(super) fn get_default_collection(&self) -> Result<Collection, ServiceError> {
        STATE.with_borrow(|state| {
            if state.default_collection_missing {
                return Err(ServiceError::NoResult);
            }
            Ok(Collection)
        })
    }
}

impl Collection {
    pub(super) fn search_items(
        &self,
        attributes: Attributes<'_>,
    ) -> Result<Vec<Item<'_>>, ServiceError> {
        check("collection search")?;
        Ok(search(Some("default"), attributes))
    }

    pub(super) fn is_locked(&self) -> Result<bool, ServiceError> {
        Ok(STATE.with_borrow(|state| state.default_collection_locked))
    }

    pub(super) fn unlock(&self) -> Result<(), ServiceError> {
        check("collection unlock")?;
        STATE.with_borrow_mut(|state| state.default_collection_locked = false);
        Ok(())
    }

    pub(super) fn create_item(
        &self,
        label: &str,
        attributes: Attributes<'_>,
        value: &[u8],
        replace: bool,
        content_type: &str,
    ) -> Result<Item<'_>, ServiceError> {
        check("create")?;
        assert!(replace);
        assert_eq!(content_type, "text/plain");
        // A provider may prompt as part of CreateItem after an explicit
        // unlock prompt has been dismissed.
        if self.is_locked()? {
            self.unlock()?;
        }
        let record = insert(
            "default",
            label,
            attributes,
            std::str::from_utf8(value).unwrap(),
        );
        Ok(Item {
            id: record.id,
            session: PhantomData,
        })
    }
}

fn search(collection: Option<&str>, attributes: Attributes<'_>) -> Vec<Item<'static>> {
    STATE.with_borrow(|state| {
        state
            .records
            .iter()
            .filter(|record| {
                collection.is_none_or(|name| record.collection == name)
                    && attributes.iter().all(|(&name, value)| {
                        record
                            .attributes
                            .get(name)
                            .is_some_and(|stored| stored == value)
                    })
            })
            .map(|record| Item {
                id: record.id.clone(),
                session: PhantomData,
            })
            .collect()
    })
}

impl Item<'_> {
    pub(super) fn get_attributes(&self) -> Result<HashMap<String, String>, ServiceError> {
        check("attributes")?;
        self.read_metadata(|record| record.attributes.clone())
    }

    pub(super) fn get_label(&self) -> Result<String, ServiceError> {
        check("label")?;
        self.read_metadata(|record| record.label.clone())
    }

    fn read_metadata<T>(&self, read: impl FnOnce(&Record) -> T) -> Result<T, ServiceError> {
        STATE.with_borrow(|state| {
            state
                .records
                .iter()
                .find(|record| record.id == self.id)
                .map(read)
                .ok_or(ServiceError::NoResult)
        })
    }

    pub(super) fn get_secret(&self) -> Result<Vec<u8>, ServiceError> {
        check("read")?;
        if STATE.with_borrow(|state| state.locked_items.contains(&self.id)) {
            return Err(ServiceError::Locked);
        }
        STATE.with_borrow(|state| {
            state
                .records
                .iter()
                .find(|record| record.id == self.id)
                .map(|record| record.value.as_bytes().to_vec())
                .ok_or(ServiceError::NoResult)
        })
    }

    pub(super) fn set_secret(&self, value: &[u8], content_type: &str) -> Result<(), ServiceError> {
        check("update")?;
        assert_eq!(content_type, "text/plain");
        STATE.with_borrow_mut(|state| {
            let record = state
                .records
                .iter_mut()
                .find(|record| record.id == self.id)
                .ok_or(ServiceError::NoResult)?;
            record.value = std::str::from_utf8(value).unwrap().to_owned();
            Ok(())
        })
    }

    pub(super) fn delete(&self) -> Result<(), ServiceError> {
        check("delete")?;
        STATE.with_borrow_mut(|state| {
            let position = state
                .records
                .iter()
                .position(|record| record.id == self.id)
                .ok_or(ServiceError::NoResult)?;
            state.records.remove(position);
            Ok(())
        })
    }

    pub(super) fn unlock(&self) -> Result<(), ServiceError> {
        check("item unlock")?;
        STATE.with_borrow_mut(|state| state.locked_items.remove(&self.id));
        Ok(())
    }
}

#[test]
fn tagged_precedes_fallback() {
    let provider = FakeProvider;
    contract::tagged_precedes_fallback(&provider);
}

#[test]
fn isolated_tagged_targetless_and_differently_tagged_entries() {
    let provider = FakeProvider;
    contract::isolated_record(&provider, "default", Some("default"));
    contract::isolated_record(&provider, "other", Some("default"));
    contract::isolated_record(&provider, "default", None);
    contract::isolated_record(&provider, "default", Some("different"));
}

#[test]
fn plain_only_provider_supports_fresh_write_and_ignores_targetless_entries_elsewhere() {
    let provider = FakeProvider;
    assert!(matches!(
        Session::connect(EncryptionType::Dh),
        Err(ServiceError::Unavailable)
    ));
    STATE.with_borrow_mut(|state| state.default_collection_locked = true);
    contract::fresh_write_ignores_other_targetless(&provider);
}

#[test]
fn duplicates_are_rejected_in_each_search_scope() {
    let provider = FakeProvider;
    contract::duplicate_matches(&provider, false);
}

#[test]
fn duplicates_split_between_locked_and_unlocked_are_rejected() {
    let provider = FakeProvider;
    // Mark every item in the other collection as locked, including newly seeded entries.
    STATE.with_borrow_mut(|state| state.lock_new_items_outside_default = true);
    contract::duplicate_matches(&provider, true);
}

#[test]
fn duplicate_metadata_read_errors_preserve_every_record() {
    for tagged in [false, true] {
        let provider = FakeProvider;
        STATE.with_borrow_mut(|state| state.lock_new_items_outside_default = tagged);
        contract::duplicate_metadata_failures(&provider, tagged);
    }
}

#[test]
fn missing_default_collection_is_a_provider_failure() {
    let _provider = FakeProvider;
    STATE.with_borrow_mut(|state| state.default_collection_missing = true);
    contract::missing_default_collection();
}

#[test]
fn lookup_propagates_provider_failures_without_falling_back() {
    use crate::secrets::get_realm_id;
    use keyring_core::Error;

    let provider = FakeProvider;
    let legacy = provider.seed("default", None, "legacy fixture");
    let tagged = provider.seed("other", Some("default"), "tagged fixture");

    STATE.with_borrow_mut(|state| state.locked_items.insert(tagged.id.clone()));
    fail_next("item unlock", ServiceError::Prompt);
    let error = get_realm_id().unwrap_err();
    assert!(matches!(
        error.downcast_ref(),
        Some(Error::NoStorageAccess(_))
    ));
    assert_eq!(get_realm_id().unwrap().as_deref(), Some("tagged fixture"));

    for operation in ["connect", "service search", "read"] {
        fail_next(operation, ServiceError::Unavailable);
        let error = get_realm_id().unwrap_err();
        assert!(matches!(
            error.downcast_ref(),
            Some(Error::PlatformFailure(_))
        ));
        contract::assert_records(&provider, &[&legacy, &tagged]);
    }

    fail_next("collection search", ServiceError::Unavailable);
    let error = crate::secrets::delete_all().unwrap_err();
    assert!(matches!(
        error.downcast_ref(),
        Some(Error::PlatformFailure(_))
    ));
    contract::assert_records(&provider, &[&legacy, &tagged]);
}

#[test]
fn failed_update_and_create_leave_the_provider_records_untouched() {
    use crate::secrets::{delete_all, set_realm_id};
    use keyring_core::Error;

    let provider = FakeProvider;
    let legacy = provider.seed("default", None, "legacy fixture");
    fail_next("update", ServiceError::Locked);
    let error = set_realm_id("must not be stored").unwrap_err();
    assert!(matches!(
        error.downcast_ref(),
        Some(Error::NoStorageAccess(_))
    ));
    contract::assert_records(&provider, &[&legacy]);

    delete_all().unwrap();
    fail_next("create", ServiceError::Unavailable);
    let error = set_realm_id("must not be stored").unwrap_err();
    assert!(matches!(
        error.downcast_ref(),
        Some(Error::PlatformFailure(_))
    ));
    contract::assert_records(&provider, &[]);
}

#[test]
fn logout_visits_accounts_in_order_and_stops_at_the_first_provider_error() {
    use crate::secrets::{
        delete_all, get_client_secret, get_refresh_token, has_refresh_token, set_access_token,
        set_client_secret, set_realm_id, set_refresh_token,
    };
    use keyring_core::Error;

    let provider = FakeProvider;
    assert!(!has_refresh_token().unwrap());
    assert!(matches!(
        get_refresh_token().unwrap_err().downcast_ref(),
        Some(Error::NoEntry)
    ));

    set_client_secret("client fixture").unwrap();
    set_access_token("access fixture").unwrap();
    set_refresh_token("refresh fixture").unwrap();
    set_realm_id("realm fixture").unwrap();
    assert_eq!(get_client_secret().unwrap(), "client fixture");
    assert_eq!(get_refresh_token().unwrap(), "refresh fixture");
    assert!(has_refresh_token().unwrap());

    let expected = [
        ("client-secret", "client fixture"),
        ("access-token", "access fixture"),
        ("refresh-token", "refresh fixture"),
        ("realm-id", "realm fixture"),
    ];
    let records = provider.records();
    assert_eq!(records.len(), expected.len());
    for (record, (account, value)) in records.iter().zip(expected) {
        assert_eq!(record.collection, "default");
        assert_eq!(
            record.attributes,
            HashMap::from([
                ("service".into(), SERVICE.into()),
                ("username".into(), account.into()),
                ("target".into(), "default".into()),
                ("application".into(), "rust-keyring".into()),
            ])
        );
        assert_eq!(record.value, value);
    }

    // The client secret is deleted before the prompt for the locked access token.
    STATE.with_borrow_mut(|state| state.locked_items.insert(records[1].id.clone()));
    fail_next("item unlock", ServiceError::Prompt);
    let error = delete_all().unwrap_err();
    assert!(matches!(
        error.downcast_ref(),
        Some(Error::NoStorageAccess(_))
    ));
    contract::assert_records(&provider, &records[1..].iter().collect::<Vec<_>>());

    fail_next("delete", ServiceError::Unavailable);
    let error = delete_all().unwrap_err();
    assert!(matches!(
        error.downcast_ref(),
        Some(Error::PlatformFailure(_))
    ));
    contract::assert_records(&provider, &records[1..].iter().collect::<Vec<_>>());

    delete_all().unwrap();
    contract::assert_records(&provider, &[]);
}

#[test]
fn fresh_write_can_use_the_provider_create_prompt_after_an_unlock_failure() {
    use crate::secrets::{get_realm_id, set_realm_id};

    let _provider = FakeProvider;
    STATE.with_borrow_mut(|state| state.default_collection_locked = true);
    fail_next("collection unlock", ServiceError::Prompt);
    set_realm_id("fresh fixture").unwrap();
    assert_eq!(get_realm_id().unwrap().as_deref(), Some("fresh fixture"));
}
