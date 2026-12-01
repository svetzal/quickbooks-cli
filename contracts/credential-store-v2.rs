// Executable contract shared by the CLI's in-process tests and the provider lab.
use std::collections::HashMap;

pub const SERVICE: &str = "mojility-qbo-cli";
pub const ACCOUNT: &str = "realm-id";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Record {
    pub id: String,
    pub collection: &'static str,
    pub value: String,
    pub label: String,
    pub attributes: HashMap<String, String>,
}

pub type Candidate = (String, HashMap<String, String>);

pub trait Fixture {
    fn seed(&self, collection: &'static str, target: Option<&str>, value: &str) -> Record;
    fn records(&self) -> Vec<Record>;
    fn candidates(&self, error: &anyhow::Error) -> Vec<Candidate>;
}

pub fn assert_records(fixture: &impl Fixture, expected: &[&Record]) {
    let mut actual = fixture.records();
    actual.sort_by(|a, b| a.id.cmp(&b.id));
    let mut expected = expected.to_vec();
    expected.sort_by(|a, b| a.id.cmp(&b.id));
    assert_eq!(actual.iter().collect::<Vec<_>>(), expected);
}

pub fn tagged_precedes_fallback(fixture: &impl Fixture) {
    use crate::secrets::{delete_all, get_realm_id, set_realm_id};

    let legacy = fixture.seed("default", None, "legacy fixture");
    let mut tagged = fixture.seed("other", Some("default"), "tagged fixture");
    assert_records(fixture, &[&legacy, &tagged]);

    assert_eq!(get_realm_id().unwrap().as_deref(), Some("tagged fixture"));
    set_realm_id("rotated fixture").unwrap();
    tagged.value = "rotated fixture".into();
    assert_records(fixture, &[&legacy, &tagged]);

    delete_all().unwrap();
    assert_records(fixture, &[&legacy]);
    assert_eq!(get_realm_id().unwrap().as_deref(), Some("legacy fixture"));
    delete_all().unwrap();
    assert_records(fixture, &[]);
}

pub fn isolated_record(fixture: &impl Fixture, collection: &'static str, target: Option<&str>) {
    use crate::secrets::{delete_all, get_realm_id, set_realm_id};

    let mut existing = fixture.seed(collection, target, "original fixture");
    assert_records(fixture, &[&existing]);
    assert_eq!(get_realm_id().unwrap().as_deref(), Some("original fixture"));

    set_realm_id("rotated fixture").unwrap();
    existing.value = "rotated fixture".into();
    assert_records(fixture, &[&existing]);

    delete_all().unwrap();
    assert_records(fixture, &[]);
    assert_eq!(get_realm_id().unwrap(), None);
}

pub fn fresh_write_ignores_other_targetless(fixture: &impl Fixture) {
    use crate::secrets::{delete_all, get_realm_id, set_realm_id};

    let outside = fixture.seed("other", None, "outside fixture");
    assert_records(fixture, &[&outside]);
    assert_eq!(get_realm_id().unwrap(), None);
    delete_all().unwrap();
    assert_records(fixture, &[&outside]);

    set_realm_id("fresh fixture").unwrap();
    let records = fixture.records();
    let inserted = records.iter().find(|entry| entry.id != outside.id).unwrap();
    let expected = Record {
        id: inserted.id.clone(),
        collection: "default",
        value: "fresh fixture".into(),
        // The backend version can appear in the label of a newly created record.
        label: inserted.label.clone(),
        attributes: HashMap::from([
            ("service".into(), SERVICE.into()),
            ("username".into(), ACCOUNT.into()),
            ("target".into(), "default".into()),
            ("application".into(), "rust-keyring".into()),
        ]),
    };
    assert_records(fixture, &[&outside, &expected]);
    assert_eq!(get_realm_id().unwrap().as_deref(), Some("fresh fixture"));

    delete_all().unwrap();
    assert_records(fixture, &[&outside]);
    assert_eq!(get_realm_id().unwrap(), None);
}

#[derive(Clone, Copy, Debug)]
pub enum MetadataRead {
    Attributes,
    Label,
}

pub trait MetadataFaults: Fixture {
    fn inject_failure(&self, read: MetadataRead);
    fn assert_storage_error(&self, error: &anyhow::Error, read: MetadataRead);
}

pub fn duplicate_matches(fixture: &impl Fixture, tagged: bool) {
    check_duplicate_matches(fixture, tagged, |operation, records| {
        let error = operation().unwrap_err();
        let mut candidates = fixture.candidates(&error);
        candidates.sort_by(|left, right| left.0.cmp(&right.0));
        assert_eq!(
            candidates,
            records.map(|record| (record.label.clone(), record.attributes.clone()))
        );
        assert_records(fixture, &records);
    });
}

pub fn duplicate_metadata_failures(fixture: &impl MetadataFaults, tagged: bool) {
    check_duplicate_matches(fixture, tagged, |operation, records| {
        for read in [MetadataRead::Attributes, MetadataRead::Label] {
            fixture.inject_failure(read);
            let error = operation().unwrap_err();
            fixture.assert_storage_error(&error, read);
            assert_records(fixture, &records);
        }
    });
}

type CredentialOperation = fn() -> anyhow::Result<()>;

fn check_duplicate_matches(
    fixture: &impl Fixture,
    tagged: bool,
    mut check: impl FnMut(CredentialOperation, [&Record; 2]),
) {
    use crate::secrets::{delete_all, get_realm_id, set_realm_id};

    let target = tagged.then_some("default");
    let first = fixture.seed("default", target, "first fixture");
    let second = fixture.seed(
        if tagged { "other" } else { "default" },
        target.or(Some("different")),
        "second fixture",
    );
    assert_records(fixture, &[&first, &second]);

    let operations: [CredentialOperation; 3] = [
        || get_realm_id().map(drop),
        || set_realm_id("must not be stored"),
        delete_all,
    ];
    for operation in operations {
        check(operation, [&first, &second]);
    }
}

pub fn missing_default_collection() {
    use crate::secrets::{delete_all, get_realm_id, set_realm_id};

    for error in [
        get_realm_id().unwrap_err(),
        set_realm_id("must not be stored").unwrap_err(),
        delete_all().unwrap_err(),
    ] {
        let message = error.to_string();
        assert!(message.starts_with("Couldn't access platform"), "{message}");
        assert!(
            message.ends_with("Secret Service: no result found"),
            "{message}"
        );
    }
}
