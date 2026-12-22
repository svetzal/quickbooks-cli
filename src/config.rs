use std::{collections::BTreeMap, fmt, fs, io::Write, path::PathBuf};

use anyhow::{Context, Result};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use crate::company::Alias;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum QboEnvironment {
    Sandbox,
    Production,
}

impl QboEnvironment {
    pub fn api_base_url(self) -> &'static str {
        match self {
            Self::Sandbox => "https://sandbox-quickbooks.api.intuit.com",
            Self::Production => "https://quickbooks.api.intuit.com",
        }
    }
}

impl fmt::Display for QboEnvironment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Sandbox => "sandbox",
            Self::Production => "production",
        })
    }
}

/// The plaintext part of this machine's state. It holds no tokens, session
/// secrets, realm IDs or write permissions: those are in the secret store.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub broker_url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub companies: BTreeMap<Alias, CompanyRecord>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CompanyRecord {
    pub environment: QboEnvironment,
    pub connected: bool,
    /// Set while a client has a link that this machine has not collected yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invitation_expires_at: Option<u64>,
}

impl CompanyRecord {
    pub fn invitation_pending(&self, now: u64) -> bool {
        self.invitation_expires_at.is_some_and(|end| end > now)
    }
}

impl Config {
    pub fn connected(&self) -> impl Iterator<Item = &Alias> {
        self.companies
            .iter()
            .filter(|(_, record)| record.connected)
            .map(|(alias, _)| alias)
    }
}

pub trait ConfigStore {
    fn load(&self) -> Result<Config>;
    fn save(&self, config: &Config) -> Result<()>;
}

pub struct ConfigFile {
    pub path: PathBuf,
}

impl ConfigStore for ConfigFile {
    fn load(&self) -> Result<Config> {
        match fs::read_to_string(&self.path) {
            Ok(text) => parse(&text).with_context(|| format!("cannot use {}", self.path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(error) => {
                Err(error).with_context(|| format!("failed to read {}", self.path.display()))
            }
        }
    }

    /// Replaces the file in one step, so a crash cannot leave half of it.
    fn save(&self, config: &Config) -> Result<()> {
        let text = toml::to_string_pretty(config)?;
        let write = || -> Result<()> {
            if let Some(parent) = self.path.parent() {
                fs::create_dir_all(parent)?;
            }
            let partial = self.path.with_extension("toml.new");
            let mut options = fs::File::options();
            options.create(true).truncate(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&partial)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            fs::rename(partial, &self.path)?;
            Ok(())
        };
        write().with_context(|| format!("failed to write {}", self.path.display()))
    }
}

fn parse(text: &str) -> Result<Config> {
    toml::from_str(text).context(
        "the configuration is not in this release's format. If an older qbo release wrote it, \
         disconnect with that release first, then delete the file and run `qbo setup`",
    )
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[derive(Default)]
    pub struct FakeConfig {
        pub saved: RefCell<Config>,
        pub refuse_writes: Cell<bool>,
    }

    impl ConfigStore for FakeConfig {
        fn load(&self) -> Result<Config> {
            // Round trip through the real format, so tests cover what the file can hold.
            parse(&toml::to_string_pretty(&*self.saved.borrow())?)
        }

        fn save(&self, config: &Config) -> Result<()> {
            anyhow::ensure!(!self.refuse_writes.get(), "disk full");
            self.saved.replace(config.clone());
            Ok(())
        }
    }

    #[test]
    fn an_older_single_company_file_is_refused_with_a_way_forward() {
        let error = parse(
            "environment = 'sandbox'\nauth_mode = 'broker'\nbroker_url = 'https://broker.invalid'\n",
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("disconnect with that release first")
        );
    }
}
