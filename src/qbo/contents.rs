//! The way of record contents from QuickBooks to the terminal or a file.
//!
//! AI agents read what this program prints, and a customer's records must not
//! reach an AI provider. So [`Reader`](super::api::Reader) returns every answer
//! as [`Contents`], and this module has the only ways out: a private file, or
//! plain values for a sandbox company, which holds test data.
use std::{
    fmt,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde_json::{Map, Value};

use crate::{
    config::QboEnvironment,
    files::{Files, git_tree},
};

const NOT_PRINTED: &str = "the records of a production company are never printed. Run the command \
     again with `--output FILE` to write them to a private file, or use `qbo export DIR`";

/// Something read from a company's books, or made from it.
pub struct Contents<T> {
    environment: QboEnvironment,
    inner: T,
}

impl<T> Contents<T> {
    pub(super) fn new(environment: QboEnvironment, inner: T) -> Self {
        Self { environment, inner }
    }

    pub fn map<U>(self, change: impl FnOnce(T) -> U) -> Contents<U> {
        Contents::new(self.environment, change(self.inner))
    }

    /// Like `map`, for a change that can fail. The reason is fixed text, so
    /// that an error message cannot quote a record.
    pub fn try_map<U>(
        self,
        change: impl FnOnce(T) -> Result<U, &'static str>,
    ) -> Result<Contents<U>> {
        let inner = change(self.inner).map_err(anyhow::Error::msg)?;
        Ok(Contents::new(self.environment, inner))
    }

    /// How many there are of something. A count may be printed for any company.
    pub fn count(&self, count: impl FnOnce(&T) -> usize) -> usize {
        count(&self.inner)
    }

    /// The plain value, for a sandbox company only.
    pub fn if_sandbox(self) -> Option<T> {
        (self.environment == QboEnvironment::Sandbox).then_some(self.inner)
    }
}

impl<T> Contents<Vec<T>> {
    pub fn extend(&mut self, more: Contents<Vec<T>>) {
        if more.environment == QboEnvironment::Production {
            self.environment = more.environment;
        }
        self.inner.extend(more.inner);
    }
}

/// Says that something is there and not what, because errors and logs use this.
impl<T> fmt::Debug for Contents<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Contents({}, not shown)", self.environment)
    }
}

/// Takes the object called `name` out of an answer.
pub fn object(answer: Value, name: &str) -> Option<Map<String, Value>> {
    match answer {
        Value::Object(mut fields) => match fields.remove(name) {
            Some(Value::Object(object)) => Some(object),
            _ => None,
        },
        _ => None,
    }
}

/// Where the answer of one command goes. Settled before any request, so that a
/// refusal or an unusable file costs nothing.
pub enum Destination<'a> {
    Terminal,
    File {
        files: &'a dyn Files,
        path: &'a Path,
    },
}

impl<'a> Destination<'a> {
    pub fn settle(
        files: &'a dyn Files,
        environment: QboEnvironment,
        output: Option<&'a Path>,
    ) -> Result<Self> {
        let Some(path) = output else {
            ensure!(environment == QboEnvironment::Sandbox, NOT_PRINTED);
            return Ok(Self::Terminal);
        };
        check_place(files, environment, path)?;
        // Making the file is the only sure test. It is not kept, because an
        // empty file could pass for an answer if the request fails.
        files.create(path, b"")?;
        files.remove(path)?;
        Ok(Self::File { files, path })
    }

    /// Returns the text for the terminal, which for a file only says that
    /// `what` was written.
    pub fn deliver(&self, text: Contents<String>, what: &str) -> Result<String> {
        match self {
            Self::Terminal => text.if_sandbox().context(NOT_PRINTED),
            Self::File { files, path } => {
                files.create(path, format!("{}\n", text.inner).as_bytes())?;
                Ok(format!("Wrote {what} to {}.", path.display()))
            }
        }
    }
}

/// A folder of captured records.
pub struct Folder<'a> {
    files: &'a dyn Files,
    path: PathBuf,
}

impl<'a> Folder<'a> {
    /// Makes the folder ready, and fails when it already holds something.
    pub fn prepare(files: &'a dyn Files, environment: QboEnvironment, path: &Path) -> Result<Self> {
        check_place(files, environment, path)?;
        files.prepare_folder(path)?;
        Ok(Self {
            files,
            path: path.into(),
        })
    }

    pub fn append(&self, name: &str, data: &[u8]) -> Result<()> {
        self.files.append(&self.path.join(name), data)
    }

    /// Adds one line of JSON for each record.
    pub fn append_records(&self, name: &str, records: &Contents<Vec<Value>>) -> Result<()> {
        let lines: String = records
            .inner
            .iter()
            .map(|record| format!("{record}\n"))
            .collect();
        self.append(name, lines.as_bytes())
    }
}

/// Files in a Git working tree can be committed and pushed by mistake, and some
/// repositories commit leftover files on a timer.
fn check_place(files: &dyn Files, environment: QboEnvironment, path: &Path) -> Result<()> {
    if environment == QboEnvironment::Sandbox {
        return Ok(());
    }
    if let Some(tree) = git_tree(files, path)? {
        anyhow::bail!(
            "{} is inside the Git working tree {}, where a production company's records could be \
             committed and pushed. Choose a place outside any Git repository",
            path.display(),
            tree.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::tests::FakeFiles;

    #[test]
    fn production_contents_never_become_terminal_text() {
        let text = || Contents::new(QboEnvironment::Production, "Example Bakery".to_owned());
        assert!(text().if_sandbox().is_none());
        assert!(text().map(|text| text + "!").if_sandbox().is_none());
        assert!(!format!("{:?}", text()).contains("Bakery"));
        // Even for a command that forgot to settle its destination first.
        let error = Destination::Terminal.deliver(text(), "it").unwrap_err();
        assert!(error.to_string().contains("--output FILE"), "{error}");

        let files = FakeFiles::default();
        let output = Some(Path::new("a.txt"));
        let destination = Destination::settle(&files, QboEnvironment::Production, output).unwrap();
        assert!(files.files.borrow().is_empty(), "no empty file is left");
        let said = destination.deliver(text(), "the record").unwrap();
        assert_eq!(said, "Wrote the record to a.txt.");
        assert_eq!(files.text("a.txt"), "Example Bakery\n");
    }
}
