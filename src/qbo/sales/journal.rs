//! Durable records of proposals and of the single write each one permits.
//! They hold business data and identifiers, never authorization material.
use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use super::{Proposal, digest_value, sandbox_only, text};

/// Where records live. Creating one is exclusive and durable, and nothing is
/// ever replaced: that is what stops a write from happening twice.
pub trait Records {
    fn read(&self, name: &str) -> Result<Option<Vec<u8>>>;
    /// Fails when the record exists.
    fn create(&self, name: &str, data: &[u8]) -> Result<()>;
}

/// Journal state of one proposal's single permitted write.
pub enum Outcome {
    NotAttempted,
    /// A claim exists without a confirmed result: reconcile by reading, never retry.
    Unknown,
    Confirmed(Value),
}

pub struct Journal<'a> {
    records: &'a dyn Records,
}

impl<'a> Journal<'a> {
    pub fn new(records: &'a dyn Records) -> Self {
        Self { records }
    }

    fn read(&self, key: &str, kind: &str) -> Result<Option<Vec<u8>>> {
        self.records.read(&name(key, kind)?)
    }

    fn create(&self, key: &str, kind: &str, data: &[u8]) -> Result<()> {
        self.records
            .create(&name(key, kind)?, data)
            .context("record already exists or cannot be claimed; reconcile instead of retrying")
    }

    pub fn save(&self, proposal: &Proposal) -> Result<String> {
        let digest = proposal.digest()?;
        if self.read(&digest, "proposal")?.is_some() {
            ensure!(
                self.load(&digest)? == *proposal,
                "existing proposal differs"
            );
            return Ok(digest);
        }
        self.create(&digest, "proposal", &serde_json::to_vec_pretty(proposal)?)?;
        Ok(digest)
    }

    /// A proposal for a production company is refused, not returned.
    pub fn load(&self, digest: &str) -> Result<Proposal> {
        let bytes = self.read(digest, "proposal")?.with_context(|| {
            format!(
                "no proposal {digest} is saved on this machine. Make one with `qbo document plan`"
            )
        })?;
        // The parse error is dropped because it can quote the proposal.
        let proposal: Proposal = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("the saved proposal {digest} is damaged"))?;
        sandbox_only(proposal.environment)?;
        ensure!(proposal.digest()? == digest, "proposal digest mismatch");
        Ok(proposal)
    }

    /// Records the intent to write. A second claim on the same proposal, on the
    /// same document's sending or on an identical creation fails.
    pub fn claim(&self, proposal: &Proposal, digest: &str, request_id: &str) -> Result<()> {
        self.create(
            digest,
            "attempt",
            &serde_json::to_vec(&json!({
                "proposal": proposal,
                "requestid": request_id,
                "outcome": "unknown; reconcile manually",
            }))?,
        )?;
        if proposal.operation == "send" {
            return self.create(
                &document_key(proposal, text(&proposal.source, "id")?)?,
                "send-attempt",
                request_id.as_bytes(),
            );
        }
        // Review evidence can change while the accounting payload stays the same.
        // A new proposal must not bypass an earlier unknown identical creation.
        let key = digest_value(&json!([
            proposal.environment,
            proposal.realm,
            proposal.kind,
            proposal.payload
        ]))?;
        self.create(
            &key,
            "create-attempt",
            &serde_json::to_vec(&json!({"digest": digest, "requestid": request_id}))?,
        )
    }

    pub fn outcome(&self, digest: &str) -> Result<Outcome> {
        if let Some(document) = self.read(digest, "result")? {
            return Ok(Outcome::Confirmed(serde_json::from_slice(&document)?));
        }
        if self.read(digest, "attempt")?.is_some() {
            return Ok(Outcome::Unknown);
        }
        Ok(Outcome::NotAttempted)
    }

    /// Confirmed result for replay, or an error when the outcome is unknown.
    pub fn result(&self, digest: &str) -> Result<Option<Value>> {
        match self.outcome(digest)? {
            Outcome::Confirmed(document) => Ok(Some(document)),
            Outcome::NotAttempted => Ok(None),
            Outcome::Unknown => bail!(
                "a previous attempt has an unknown outcome or is still running; do not retry. \
                 Find the document in QuickBooks, then run \
                 `qbo document reconcile {digest} --id DOCUMENT_ID`"
            ),
        }
    }

    pub fn complete(&self, digest: &str, proposal: &Proposal, document: &Value) -> Result<()> {
        if proposal.operation == "create" {
            self.create(
                &document_key(proposal, text(document, "Id")?)?,
                "created",
                digest.as_bytes(),
            )?;
        }
        self.create(digest, "result", &serde_json::to_vec(document)?)
    }

    /// Only an unchanged document that this tool created may be sent, and only once.
    pub fn require_created(&self, proposal: &Proposal) -> Result<()> {
        let key = document_key(proposal, text(&proposal.source, "id")?)?;
        let digest = self
            .read(&key, "created")?
            .context("sending requires a document created and recorded by this release")?;
        let original = self
            .read(std::str::from_utf8(&digest)?, "result")?
            .context("the creation record is incomplete")?;
        let original: Value = serde_json::from_slice(&original)?;
        // QuickBooks increments SyncToken on every change to a transaction.
        let current = &proposal.review["document"];
        ensure!(
            original["Id"] == current["Id"] && original["SyncToken"] == current["SyncToken"],
            "document changed since creation (SyncToken differs); remote edits unsupported in this release"
        );
        ensure!(
            self.read(&key, "send-attempt")?.is_none(),
            "sending already attempted; reconcile manually"
        );
        Ok(())
    }

    /// The journal's account of one proposal, for a person.
    pub fn describe(&self, digest: &str) -> Result<String> {
        let request = || -> Result<String> {
            let attempt = self.read(digest, "attempt")?.unwrap_or_default();
            let attempt: Value = serde_json::from_slice(&attempt).unwrap_or_default();
            Ok(attempt["requestid"].as_str().unwrap_or("none").into())
        };
        Ok(match self.outcome(digest)? {
            Outcome::NotAttempted => "not executed yet".into(),
            Outcome::Unknown => format!(
                "UNKNOWN. It was attempted (requestid {}) and never confirmed. It will not be \
                 sent again. Find the document in QuickBooks, then run \
                 `qbo document reconcile {digest} --id DOCUMENT_ID`",
                request()?
            ),
            Outcome::Confirmed(document) => format!(
                "confirmed (requestid {}). {}",
                request()?,
                self.load(digest)?.outcome(&document)
            ),
        })
    }
}

fn document_key(proposal: &Proposal, id: &str) -> Result<String> {
    digest_value(&json!([proposal.kind, proposal.realm, id]))
}

fn name(key: &str, kind: &str) -> Result<String> {
    ensure!(
        key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()),
        "a proposal digest is 64 hexadecimal characters"
    );
    Ok(format!("{key}.{kind}"))
}

/// Private files, synced to disk before the write they describe is sent.
pub struct RecordFiles {
    root: PathBuf,
}

impl RecordFiles {
    pub fn open(root: &Path) -> Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
            if let Some(parent) = root.parent() {
                fs::create_dir_all(parent)?;
            }
            match fs::DirBuilder::new().mode(0o700).create(root) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
            let meta = fs::symlink_metadata(root)?;
            ensure!(
                meta.is_dir() && meta.permissions().mode() & 0o077 == 0,
                "journal must be a private directory (0700): {}",
                root.display()
            );
            Ok(Self { root: root.into() })
        }
        #[cfg(not(unix))]
        {
            let _ = root;
            bail!("durable private journal requires Unix permissions")
        }
    }
}

impl Records for RecordFiles {
    fn read(&self, name: &str) -> Result<Option<Vec<u8>>> {
        match fs::read(self.root.join(name)) {
            Ok(data) => Ok(Some(data)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn create(&self, name: &str, data: &[u8]) -> Result<()> {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(self.root.join(name))?;
        file.write_all(data)?;
        file.sync_all()?;
        fs::File::open(&self.root)?.sync_all()?;
        Ok(())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::{cell::RefCell, collections::BTreeMap};

    #[derive(Default)]
    pub struct FakeRecords(pub RefCell<BTreeMap<String, Vec<u8>>>);

    impl Records for FakeRecords {
        fn read(&self, name: &str) -> Result<Option<Vec<u8>>> {
            Ok(self.0.borrow().get(name).cloned())
        }

        fn create(&self, name: &str, data: &[u8]) -> Result<()> {
            let mut records = self.0.borrow_mut();
            ensure!(!records.contains_key(name), "exists");
            records.insert(name.into(), data.into());
            Ok(())
        }
    }

    #[test]
    fn a_digest_cannot_name_another_file() {
        let records = FakeRecords::default();
        assert!(Journal::new(&records).load("../escape").is_err());
        assert!(Journal::new(&records).load(&"a".repeat(64)).is_err());
    }

    #[test]
    fn a_damaged_proposal_is_not_quoted() {
        let records = FakeRecords::default();
        let digest = "a".repeat(64);
        let name = format!("{digest}.proposal");
        records
            .create(&name, br#"{"version": "Example Bakery"}"#)
            .unwrap();
        let error = Journal::new(&records).load(&digest).unwrap_err();
        let error = format!("{error:#}");
        assert!(error.contains("damaged"), "{error}");
        assert!(!error.contains("Bakery"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "integration: writes private files in a temporary directory"]
    fn records_are_private_exclusive_and_survive_reopening() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("qbo-journal-{}", uuid::Uuid::new_v4()));
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        RecordFiles::open(&root).unwrap().create("a", b"1").unwrap();
        let reopened = RecordFiles::open(&root).unwrap();
        assert!(reopened.create("a", b"2").is_err());
        assert_eq!(reopened.read("a").unwrap().as_deref(), Some(&b"1"[..]));
        assert_eq!(reopened.read("b").unwrap(), None);
        assert_eq!((mode(&root), mode(&root.join("a"))), (0o700, 0o600));
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(RecordFiles::open(&root).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
