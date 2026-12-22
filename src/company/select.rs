//! Which company a command works on. The choice is made anew for every command
//! and never remembered, so work for one client cannot drift into another's books.
use anyhow::{Result, bail};

use super::Alias;
use crate::config::Config;

/// How the company was named. Writes accept only the explicit flag.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Named {
    Flag,
    Variable,
    /// Nobody named it; it is the only connected company.
    OnlyCompany,
}

#[derive(Debug, PartialEq)]
pub struct Selection {
    pub alias: Alias,
    pub named: Named,
}

pub fn select(flag: Option<&Alias>, variable: Option<&str>, config: &Config) -> Result<Selection> {
    let (wanted, named) = match (flag, variable.filter(|value| !value.is_empty())) {
        (Some(alias), _) => (alias.clone(), Named::Flag),
        (None, Some(value)) => (
            value
                .parse()
                .map_err(|error| anyhow::anyhow!("QBO_COMPANY is not usable: {error}"))?,
            Named::Variable,
        ),
        (None, None) => {
            let mut connected = config.connected();
            return match (connected.next(), connected.next()) {
                (Some(only), None) => Ok(Selection {
                    alias: only.clone(),
                    named: Named::OnlyCompany,
                }),
                (Some(_), Some(_)) => bail!(
                    "several companies are connected: {}. Name one with `--company NAME`",
                    names(config)
                ),
                (None, _) => bail!("{NO_COMPANY}"),
            };
        }
    };
    match config.companies.get(&wanted) {
        Some(record) if record.connected => Ok(Selection {
            alias: wanted,
            named,
        }),
        Some(_) => bail!(
            "{wanted} has an invitation but is not connected yet. After the client approves it, \
             collect it with `qbo company connect {wanted}`"
        ),
        None if config.connected().next().is_none() => {
            bail!("no company is named {wanted}. {NO_COMPANY}")
        }
        None => bail!(
            "no company is named {wanted}. Connected companies: {}",
            names(config)
        ),
    }
}

const NO_COMPANY: &str = "No company is connected yet. Connect one with \
     `qbo company connect NAME --environment sandbox`, or see `qbo company --help`";

fn names(config: &Config) -> String {
    config
        .connected()
        .map(Alias::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        company::tests::alias,
        config::{CompanyRecord, QboEnvironment},
    };

    fn config(companies: &[(&str, bool)]) -> Config {
        Config {
            broker_url: None,
            companies: companies
                .iter()
                .map(|&(name, connected)| {
                    (
                        alias(name),
                        CompanyRecord {
                            environment: QboEnvironment::Sandbox,
                            connected,
                            invitation_expires_at: (!connected).then_some(9),
                        },
                    )
                })
                .collect(),
        }
    }

    #[test]
    fn the_flag_wins_over_the_variable_and_each_is_reported() {
        let config = config(&[("acme", true), ("globex", true)]);
        let chosen = select(Some(&alias("acme")), Some("globex"), &config).unwrap();
        assert_eq!((chosen.alias.as_str(), chosen.named), ("acme", Named::Flag));
        let chosen = select(None, Some("globex"), &config).unwrap();
        assert_eq!(
            (chosen.alias.as_str(), chosen.named),
            ("globex", Named::Variable)
        );
    }

    #[test]
    fn a_single_connected_company_is_the_default_and_invitations_do_not_count() {
        let chosen = select(
            None,
            Some(""),
            &config(&[("acme", true), ("globex", false)]),
        )
        .unwrap();
        assert_eq!(
            (chosen.alias.as_str(), chosen.named),
            ("acme", Named::OnlyCompany)
        );
    }

    #[test]
    fn an_unclear_choice_fails_and_lists_the_names() {
        let two = config(&[("acme", true), ("globex", true)]);
        for result in [
            select(None, None, &two),
            select(Some(&alias("initech")), None, &two),
        ] {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("acme, globex"), "{error}");
        }
        assert!(select(None, Some("Not A Name"), &two).is_err());
        let error = select(None, None, &config(&[])).unwrap_err().to_string();
        assert!(error.contains("qbo company connect"), "{error}");
        let pending = config(&[("acme", false)]);
        let error = select(Some(&alias("acme")), None, &pending).unwrap_err();
        assert!(error.to_string().contains("`qbo company connect acme`"));
    }
}
