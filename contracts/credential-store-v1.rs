// Executable contract shared by the CLI's in-process tests and the provider lab.
pub const SERVICE: &str = "mojility-qbo-cli";
pub const ACCOUNT: &str = "realm-id";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Record {
    pub id: String,
    pub collection: &'static str,
    pub service: String,
    pub account: String,
    pub target: Option<String>,
    pub application: Option<String>,
    pub value: String,
}

pub trait Fixture {
    fn seed(&self, collection: &'static str, target: Option<&str>, value: &str) -> Record;
    fn records(&self) -> Vec<Record>;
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
        service: SERVICE.into(),
        account: ACCOUNT.into(),
        target: Some("default".into()),
        application: Some("rust-keyring".into()),
        value: "fresh fixture".into(),
    };
    assert_records(fixture, &[&outside, &expected]);
    assert_eq!(get_realm_id().unwrap().as_deref(), Some("fresh fixture"));

    delete_all().unwrap();
    assert_records(fixture, &[&outside]);
    assert_eq!(get_realm_id().unwrap(), None);
}

pub fn duplicate_matches(fixture: &impl Fixture, tagged: bool) {
    use crate::secrets::{delete_all, get_realm_id, set_realm_id};

    let target = tagged.then_some("default");
    let first = fixture.seed("default", target, "first fixture");
    let second = fixture.seed(
        if tagged { "other" } else { "default" },
        target.or(Some("different")),
        "second fixture",
    );
    assert_records(fixture, &[&first, &second]);

    let operations: [fn() -> anyhow::Result<()>; 3] = [
        || get_realm_id().map(drop),
        || set_realm_id("must not be stored"),
        delete_all,
    ];
    for operation in operations {
        let error = operation().unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("Entry is matched by 2 credentials"),
            "{error}"
        );
        assert_records(fixture, &[&first, &second]);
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
