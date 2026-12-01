// Built only in the disposable source copy prepared by credential-store-replay.sh.
#[cfg(not(target_os = "linux"))]
compile_error!("the credential replay requires the Linux Secret Service backend");

#[path = "../contracts/credential-store-v2.rs"]
mod contract;
mod credential_store_legacy_errors;
#[allow(dead_code)]
mod secrets;

use contract::{Candidate, Fixture, MetadataFaults, MetadataRead, Record};
use dbus_secret_service::FakeProvider;

mod fixture {
    pub use dbus_secret_service::{ACCOUNT, MetadataRead, Record, SERVICE};
}

impl Fixture for FakeProvider {
    fn seed(&self, collection: &'static str, target: Option<&str>, value: &str) -> Record {
        self.seed(collection, target, value)
    }

    fn records(&self) -> Vec<Record> {
        self.records()
    }

    fn candidates(&self, error: &anyhow::Error) -> Vec<Candidate> {
        credential_store_legacy_errors::candidates(error)
    }
}

impl MetadataFaults for FakeProvider {
    fn inject_failure(&self, read: MetadataRead) {
        self.fail_metadata_read(read);
    }

    fn assert_storage_error(&self, error: &anyhow::Error, read: MetadataRead) {
        let Some(keyring::Error::NoStorageAccess(cause)) = error.downcast_ref() else {
            panic!("expected storage access error reading {read:?}, got {error}");
        };
        self.assert_metadata_cause(read, cause.as_ref());
    }
}

#[test]
fn selection_rotation_and_deletion() {
    let provider = FakeProvider;
    for (collection, target) in [
        ("default", Some("default")),
        ("other", Some("default")),
        ("default", None),
        ("default", Some("different")),
    ] {
        contract::isolated_record(&provider, collection, target);
    }
    contract::tagged_precedes_fallback(&provider);
    contract::fresh_write_ignores_other_targetless(&provider);
}

#[test]
fn ordinary_ambiguity_reports_candidate_labels_and_attributes() {
    for tagged in [false, true] {
        let provider = FakeProvider;
        if tagged {
            provider.lock_other_collection();
        }
        contract::duplicate_matches(&provider, tagged);
    }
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
