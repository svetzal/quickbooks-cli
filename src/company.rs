//! The companies this machine can reach. Each has a short name chosen here, its
//! own entry in the secret store, and its own lock.
use std::fmt;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{
    app::App,
    config::{CompanyRecord, Config, QboEnvironment},
    locks::Held,
    qbo::permit::Grants,
};

pub mod connect;
pub mod manage;
pub mod select;

/// The local name of a connected company, such as `acme`.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct Alias(String);

impl Alias {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::str::FromStr for Alias {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, String> {
        let words_are_valid = value.split('-').all(|word| {
            !word.is_empty()
                && word
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        });
        if value.len() <= 40 && words_are_valid {
            Ok(Self(value.to_owned()))
        } else {
            Err(
                "a company name has lowercase letters, digits and single hyphens, \
                 with 40 characters at most, such as acme or acme-sandbox"
                    .into(),
            )
        }
    }
}

impl TryFrom<String> for Alias {
    type Error = String;

    fn try_from(value: String) -> Result<Self, String> {
        value.parse()
    }
}

impl From<Alias> for String {
    fn from(alias: Alias) -> Self {
        alias.0
    }
}

impl fmt::Display for Alias {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One authorized company, stored as a single secret so that a token rotation
/// replaces every part of it or none. It has no `Debug` implementation on purpose.
#[derive(Clone, Deserialize, Serialize)]
pub struct Connection {
    pub environment: QboEnvironment,
    pub realm_id: String,
    pub access_token: String,
    pub access_expires_at: u64,
    pub refresh_token: String,
    /// Kept beside the tokens, because a plain configuration file is too easy
    /// to edit for something that widens what this tool may do.
    #[serde(default)]
    pub grants: Grants,
}

/// What this machine needs to collect the tokens after a client uses a link.
#[derive(Clone, Deserialize, Serialize)]
pub struct Invitation {
    pub environment: QboEnvironment,
    pub session_id: String,
    pub poll_secret: String,
    pub expires_at: u64,
    /// Kept so the same link can be shown again. It opens a page and grants nothing here.
    pub url: String,
}

/// Reads and writes of company state, shared by every command.
impl App<'_> {
    pub fn lock_company(&self, alias: &Alias) -> Result<Box<dyn Held>> {
        self.locks.lock(&format!("company-{alias}"))
    }

    pub fn update_config<T>(&self, change: impl FnOnce(&mut Config) -> Result<T>) -> Result<T> {
        let _held = self.locks.lock("configuration")?;
        let mut config = self.config.load()?;
        let result = change(&mut config)?;
        self.config.save(&config)?;
        Ok(result)
    }

    pub fn connection(&self, alias: &Alias) -> Result<Option<Connection>> {
        self.stored(&connection_account(alias), alias)
    }

    pub fn store_connection(&self, alias: &Alias, connection: &Connection) -> Result<()> {
        self.secrets.set(
            &connection_account(alias),
            &serde_json::to_string(connection)?,
        )
    }

    pub fn invitation(&self, alias: &Alias) -> Result<Option<Invitation>> {
        self.stored(&invitation_account(alias), alias)
    }

    pub fn store_invitation(&self, alias: &Alias, invitation: &Invitation) -> Result<()> {
        self.secrets.set(
            &invitation_account(alias),
            &serde_json::to_string(invitation)?,
        )
    }

    /// Forgets an invitation. A company that was never connected disappears with it.
    pub fn forget_invitation(&self, alias: &Alias) -> Result<()> {
        self.secrets.delete(&invitation_account(alias))?;
        self.update_config(|config| {
            if let Some(record) = config.companies.get_mut(alias) {
                record.invitation_expires_at = None;
                if !record.connected {
                    config.companies.remove(alias);
                }
            }
            Ok(())
        })
    }

    /// Removes every local trace of a company. Intuit is not told.
    pub fn forget_company(&self, alias: &Alias) -> Result<()> {
        self.secrets.delete(&connection_account(alias))?;
        self.secrets.delete(&invitation_account(alias))?;
        self.update_config(|config| {
            config.companies.remove(alias);
            Ok(())
        })
    }

    /// The connection for a company that the configuration lists as connected.
    pub fn connected(&self, alias: &Alias, record: &CompanyRecord) -> Result<Connection> {
        let connection = self.connection(alias)?.with_context(|| {
            format!(
                "the secret store has no credentials for {alias}. Reconnect it: \
                 `qbo company connect {alias} --environment {}`",
                record.environment
            )
        })?;
        ensure!(
            connection.environment == record.environment,
            "the configuration says {alias} is a {} company, but it was connected as {}. \
             Someone edited the configuration file; restore it, or remove and reconnect {alias}",
            record.environment,
            connection.environment
        );
        Ok(connection)
    }

    fn stored<T: DeserializeOwned>(&self, account: &str, alias: &Alias) -> Result<Option<T>> {
        self.secrets
            .get(account)?
            // The parse error is dropped because it can quote the stored value.
            .map(|text| {
                serde_json::from_str(&text).map_err(|_| {
                    anyhow::anyhow!(
                        "the secret store entry for {alias} is damaged. Clear it with \
                         `qbo company remove {alias} --apply`, then connect again"
                    )
                })
            })
            .transpose()
    }
}

fn connection_account(alias: &Alias) -> String {
    format!("company/{alias}")
}

fn invitation_account(alias: &Alias) -> String {
    format!("invitation/{alias}")
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn alias(name: &str) -> Alias {
        name.parse().unwrap()
    }

    pub fn connection(realm: &str) -> Connection {
        Connection {
            environment: QboEnvironment::Sandbox,
            realm_id: realm.into(),
            access_token: "stored-access-placeholder".into(),
            access_expires_at: 10_000,
            refresh_token: "stored-refresh-placeholder".into(),
            grants: Grants::new(),
        }
    }

    #[test]
    fn names_are_short_kebab_case() {
        for name in ["acme", "acme-2", "a", &"a".repeat(40)] {
            assert!(name.parse::<Alias>().is_ok(), "{name}");
        }
        for name in [
            "",
            "Acme",
            "acme_2",
            "-acme",
            "acme-",
            "acme--2",
            "acme inc",
            "../acme",
            "acmé",
            &"a".repeat(41),
        ] {
            assert!(name.parse::<Alias>().is_err(), "{name}");
        }
    }
}
