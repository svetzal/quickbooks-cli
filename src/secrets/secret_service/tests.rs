use std::collections::HashMap;

use super::{
    ServiceError, fixture,
    provider::{EncryptionType, FakeProvider, Session, fail_next},
};

#[path = "../../../contracts/credential-store-v2.rs"]
mod contract;
use contract::{Candidate, Fixture, MetadataFaults, MetadataRead, Record};
use fixture::SERVICE;

impl Fixture for FakeProvider {
    fn seed(&self, collection: &'static str, target: Option<&str>, value: &str) -> Record {
        self.seed(collection, target, value)
    }

    fn records(&self) -> Vec<Record> {
        self.records()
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
        self.fail_metadata_read(read);
    }

    fn assert_storage_error(&self, error: &anyhow::Error, read: MetadataRead) {
        let Some(keyring_core::Error::NoStorageAccess(cause)) = error.downcast_ref() else {
            panic!("expected storage access error reading {read:?}, got {error}");
        };
        self.assert_metadata_cause(read, cause.as_ref());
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
    provider.lock_default_collection();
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
    provider.lock_other_collection();
    contract::duplicate_matches(&provider, true);
}

#[test]
fn duplicate_metadata_read_errors_preserve_every_record() {
    for tagged in [false, true] {
        let provider = FakeProvider;
        if tagged {
            provider.lock_other_collection();
        }
        contract::duplicate_metadata_failures(&provider, tagged);
    }
}

#[test]
fn missing_default_collection_is_a_provider_failure() {
    let provider = FakeProvider;
    provider.remove_default_collection();
    contract::missing_default_collection();
}

#[test]
fn lookup_propagates_provider_failures_without_falling_back() {
    use crate::secrets::{PlatformStore, SecretStore, get_realm_id};
    use keyring_core::Error;

    let provider = FakeProvider;
    let legacy = provider.seed("default", None, "legacy fixture");
    let tagged = provider.seed("other", Some("default"), "tagged fixture");

    provider.lock_item(&tagged.id);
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
    // Only an account without a tagged entry gets as far as this search.
    let error = PlatformStore.delete("company/acme").unwrap_err();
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
fn each_company_has_its_own_entry_and_removing_one_leaves_the_others() {
    use crate::secrets::{PlatformStore, SecretStore};
    use keyring_core::Error;

    let provider = FakeProvider;
    assert_eq!(PlatformStore.get("company/acme").unwrap(), None);
    PlatformStore.set("company/acme", "acme fixture").unwrap();
    PlatformStore.set("company/other", "other fixture").unwrap();
    assert_eq!(
        PlatformStore.get("company/acme").unwrap().as_deref(),
        Some("acme fixture")
    );

    let records = provider.records();
    let expected = [
        ("company/acme", "acme fixture"),
        ("company/other", "other fixture"),
    ];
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

    provider.lock_item(&records[0].id);
    fail_next("item unlock", ServiceError::Prompt);
    let error = PlatformStore.delete("company/acme").unwrap_err();
    assert!(matches!(
        error.downcast_ref(),
        Some(Error::NoStorageAccess(_))
    ));
    fail_next("delete", ServiceError::Unavailable);
    let error = PlatformStore.delete("company/acme").unwrap_err();
    assert!(matches!(
        error.downcast_ref(),
        Some(Error::PlatformFailure(_))
    ));
    contract::assert_records(&provider, &records.iter().collect::<Vec<_>>());

    PlatformStore.delete("company/acme").unwrap();
    contract::assert_records(&provider, &[&records[1]]);
    // Removing an absent entry succeeds, so an interrupted removal can be repeated.
    PlatformStore.delete("company/acme").unwrap();
}

#[test]
fn fresh_write_can_use_the_provider_create_prompt_after_an_unlock_failure() {
    use crate::secrets::{get_realm_id, set_realm_id};

    let provider = FakeProvider;
    provider.lock_default_collection();
    fail_next("collection unlock", ServiceError::Prompt);
    set_realm_id("fresh fixture").unwrap();
    assert_eq!(get_realm_id().unwrap().as_deref(), Some("fresh fixture"));
}
