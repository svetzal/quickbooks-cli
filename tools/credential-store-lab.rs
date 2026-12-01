// Built only in the disposable source copy prepared by credential-store-lab.sh.
#![allow(dead_code)]

#[path = "../contracts/credential-store-v2.rs"]
mod contract;
mod secrets;

use std::{
    collections::HashMap,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    time::Duration,
};

use contract::{ACCOUNT, Candidate, Fixture, Record, SERVICE};
use dbus::{
    Path,
    arg::{RefArg, Variant},
    blocking::{Connection, Proxy},
};
use dbus_secret_service::{Collection, EncryptionType, Item, SecretService};

const LAB_KEYRING_PASSWORD: &[u8] = b"synthetic-lab-unlock";
const SECRET_SERVICE: &str = "org.freedesktop.Secret.Service";
const LOGIN_COLLECTION: &str = "/org/freedesktop/secrets/collection/login";

fn service_proxy(connection: &Connection) -> Proxy<'_, &Connection> {
    connection.with_proxy(
        "org.freedesktop.secrets",
        "/org/freedesktop/secrets",
        Duration::from_secs(10),
    )
}

fn start_lab_keyring() {
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap());
    let mut daemon = Command::new("gnome-keyring-daemon")
        .args(["--unlock", "--components=secrets", "--control-directory"])
        .arg(runtime.join("keyring"))
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    daemon
        .stdin
        .take()
        .unwrap()
        .write_all(LAB_KEYRING_PASSWORD)
        .unwrap();
    assert!(daemon.wait().unwrap().success());
    let connection = Connection::new_session().unwrap();
    service_proxy(&connection)
        .method_call::<(), _, _, _>(
            SECRET_SERVICE,
            "SetAlias",
            ("default", Path::new(LOGIN_COLLECTION).unwrap()),
        )
        .unwrap();
}

struct Provider {
    session: SecretService,
    mixed_duplicates: bool,
}

impl Provider {
    fn collection(&self, name: &str) -> Collection<'_> {
        self.session
            .get_collection_by_alias(if name == "default" {
                "default"
            } else {
                "session"
            })
            .unwrap()
    }

    fn lock_default_match(&self) {
        self.collection("default").lock().unwrap();
        let matches = self
            .session
            .search_items(HashMap::from([
                ("service", SERVICE),
                ("username", ACCOUNT),
                ("target", "default"),
            ]))
            .unwrap();
        assert_eq!((matches.locked.len(), matches.unlocked.len()), (1, 1));
    }

    fn unlock_default_collection(&self) {
        let collection = self.collection("default");
        assert!(collection.is_locked().unwrap());
        let connection = Connection::new_session().unwrap();
        let proxy = service_proxy(&connection);
        let (_, session): (Variant<Box<dyn RefArg>>, Path<'static>) = proxy
            .method_call(SECRET_SERVICE, "OpenSession", ("plain", Variant("")))
            .unwrap();
        // This GNOME-specific call restores fixture access without a desktop prompt.
        proxy
            .method_call::<(), _, _, _>(
                "org.gnome.keyring.InternalUnsupportedGuiltRiddenInterface",
                "UnlockWithMasterPassword",
                (
                    &collection.path,
                    (
                        session,
                        Vec::<u8>::new(),
                        LAB_KEYRING_PASSWORD,
                        "text/plain",
                    ),
                ),
            )
            .unwrap();
        assert!(!collection.is_locked().unwrap());
    }
}

fn read(collection: &'static str, item: &Item<'_>) -> Record {
    Record {
        id: item.path.to_string(),
        collection,
        label: item.get_label().unwrap(),
        attributes: item.get_attributes().unwrap(),
        value: String::from_utf8(item.get_secret().unwrap()).unwrap(),
    }
}

impl Fixture for Provider {
    fn seed(&self, collection: &'static str, target: Option<&str>, value: &str) -> Record {
        let label = format!("Synthetic {value} label");
        let mut attrs = HashMap::from([
            ("service", SERVICE),
            ("username", ACCOUNT),
            ("fixture", value),
        ]);
        if let Some(target) = target {
            attrs.insert("target", target);
        }
        if self.mixed_duplicates && collection == "default" {
            // GNOME supplies this attribute when it reloads an unspecified schema.
            attrs.insert("xdg:schema", "org.freedesktop.Secret.Generic");
        }
        let collection_handle = self.collection(collection);
        let item = collection_handle
            .create_item(&label, attrs.clone(), value.as_bytes(), false, "text/plain")
            .unwrap();
        println!("seeded {collection} {} target={target:?}", item.path);
        let record = read(collection, &item);
        assert_eq!(record.label, label);
        assert_eq!(record.value, value);
        for (key, value) in attrs {
            assert_eq!(record.attributes[key], value);
        }
        if self.mixed_duplicates && collection == "other" {
            self.lock_default_match();
        }
        record
    }

    fn records(&self) -> Vec<Record> {
        // Inspect secrets only after checking the CLI has left the locked
        // collection locked. Restore the split before its next operation.
        if self.mixed_duplicates {
            self.unlock_default_collection();
        }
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
        if self.mixed_duplicates {
            self.lock_default_match();
        }
        println!(
            "snapshot: {:?}",
            records
                .iter()
                .map(|r| (&r.id, r.collection))
                .collect::<Vec<_>>()
        );
        records
    }

    #[cfg(feature = "legacy-keyring")]
    fn candidates(&self, error: &anyhow::Error) -> Vec<Candidate> {
        use keyring::{Error, secret_service::SsCredential};

        let Some(Error::Ambiguous(candidates)) = error.downcast_ref() else {
            panic!("expected candidate metadata, got {error}");
        };
        candidates
            .iter()
            .map(|candidate| {
                let candidate = candidate.as_any().downcast_ref::<SsCredential>().unwrap();
                (candidate.label.clone(), candidate.attributes.clone())
            })
            .collect()
    }

    #[cfg(not(feature = "legacy-keyring"))]
    fn candidates(&self, error: &anyhow::Error) -> Vec<Candidate> {
        use secrets::secret_service::AmbiguousCredentials;

        error
            .downcast_ref::<AmbiguousCredentials>()
            .unwrap_or_else(|| panic!("expected candidate metadata, got {error}"))
            .0
            .iter()
            .map(|candidate| (candidate.label.clone(), candidate.attributes.clone()))
            .collect()
    }
}

fn main() {
    start_lab_keyring();
    let mut provider = Provider {
        session: SecretService::connect(EncryptionType::Plain).unwrap(),
        mixed_duplicates: false,
    };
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
    for (tagged, mixed) in [(false, false), (true, false), (true, true)] {
        provider.mixed_duplicates = mixed;
        contract::duplicate_matches(&provider, tagged);
        println!(
            "duplicates, tagged={tagged}, mixed lock state={mixed}: lookup, rotation and deletion identified each candidate and preserved records"
        );
        if mixed {
            provider.unlock_default_collection();
        }
        for name in ["default", "other"] {
            for item in provider.collection(name).get_all_items().unwrap() {
                item.delete().unwrap();
            }
        }
    }
    provider.collection("default").delete().unwrap();
    assert!(provider.session.get_default_collection().is_err());
    contract::missing_default_collection();
    println!("missing default collection reported as a storage access error");
}
