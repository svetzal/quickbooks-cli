// Built only in the disposable source copy prepared by credential-store-lab.sh.
#![allow(dead_code)]

#[path = "../contracts/credential-store-v1.rs"]
mod contract;
mod secrets;

use std::collections::HashMap;

use contract::{ACCOUNT, Fixture, Record, SERVICE};
use dbus_secret_service::{Collection, EncryptionType, Item, SecretService};

struct Provider(SecretService);

impl Provider {
    fn collection(&self, name: &str) -> Collection<'_> {
        self.0
            .get_collection_by_alias(if name == "default" {
                "default"
            } else {
                "session"
            })
            .unwrap()
    }
}

fn read(collection: &'static str, item: &Item<'_>) -> Record {
    let mut attrs = item.get_attributes().unwrap();
    Record {
        id: item.path.to_string(),
        collection,
        service: attrs.remove("service").unwrap(),
        account: attrs.remove("username").unwrap(),
        target: attrs.remove("target"),
        application: attrs.remove("application"),
        value: String::from_utf8(item.get_secret().unwrap()).unwrap(),
    }
}

impl Fixture for Provider {
    fn seed(&self, collection: &'static str, target: Option<&str>, value: &str) -> Record {
        let mut attrs = HashMap::from([("service", SERVICE), ("username", ACCOUNT)]);
        if let Some(target) = target {
            attrs.insert("target", target);
        }
        let collection_handle = self.collection(collection);
        let item = collection_handle
            .create_item(
                "Synthetic credential contract fixture",
                attrs,
                value.as_bytes(),
                false,
                "text/plain",
            )
            .unwrap();
        println!("seeded {collection} {} target={target:?}", item.path);
        Record {
            id: item.path.to_string(),
            collection,
            service: SERVICE.into(),
            account: ACCOUNT.into(),
            target: target.map(str::to_owned),
            application: None,
            value: value.into(),
        }
    }

    fn records(&self) -> Vec<Record> {
        let records: Vec<_> = ["default", "other"]
            .into_iter()
            .flat_map(|name| {
                self.collection(name)
                    .get_all_items()
                    .unwrap()
                    .iter()
                    .map(|item| read(name, item))
                    .collect::<Vec<_>>()
            })
            .collect();
        println!(
            "snapshot: {:?}",
            records
                .iter()
                .map(|r| (
                    &r.id,
                    r.collection,
                    &r.service,
                    &r.account,
                    &r.target,
                    &r.application
                ))
                .collect::<Vec<_>>()
        );
        records
    }
}

fn main() {
    let provider = Provider(SecretService::connect(EncryptionType::Plain).unwrap());
    assert_ne!(
        provider.collection("default").path,
        provider.collection("other").path
    );
    for (collection, target) in [
        ("default", Some("default")),
        ("other", Some("default")),
        ("default", None),
        ("default", Some("different")),
    ] {
        contract::isolated_record(&provider, collection, target);
        println!(
            "isolated {collection} target={target:?}: lookup, in-place rotation and deletion passed"
        );
    }
    contract::tagged_precedes_fallback(&provider);
    println!(
        "coexisting records: tagged precedence, in-place rotation and fallback after deletion passed"
    );
    contract::fresh_write_ignores_other_targetless(&provider);
    println!("outside targetless record survived; new tagged default record verified and deleted");

    for item in provider.collection("other").get_all_items().unwrap() {
        item.delete().unwrap();
    }
    for tagged in [false, true] {
        contract::duplicate_matches(&provider, tagged);
        println!(
            "duplicates, service-wide tagged={tagged}: lookup, rotation and deletion rejected; records preserved"
        );
        for name in ["default", "other"] {
            for item in provider.collection(name).get_all_items().unwrap() {
                item.delete().unwrap();
            }
        }
    }
    provider.collection("default").delete().unwrap();
    assert!(provider.0.get_default_collection().is_err());
    contract::missing_default_collection();
    println!("missing default collection reported as a storage access error");
}
