//! Permission to change a company's books. A company starts with none. The owner
//! grants one kind of write at a time, and a [`WritePermit`] can be made only
//! here, after every local check on one exact proposal has passed.
use std::collections::BTreeSet;

use anyhow::{Result, ensure};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use super::sales::{Proposal, Write};
use crate::{
    company::{Alias, select::Named},
    config::QboEnvironment,
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Grant {
    CreateEstimate,
    SendEstimate,
    CreateInvoice,
    SendInvoice,
}

impl Grant {
    pub fn name(self) -> &'static str {
        match self {
            Self::CreateEstimate => "create-estimate",
            Self::SendEstimate => "send-estimate",
            Self::CreateInvoice => "create-invoice",
            Self::SendInvoice => "send-invoice",
        }
    }
}

pub type Grants = BTreeSet<Grant>;

/// `read-only`, or `read, create-estimate, send-estimate`.
pub fn describe(grants: &Grants) -> String {
    if grants.is_empty() {
        return "read-only".into();
    }
    let mut parts = vec!["read"];
    parts.extend(grants.iter().map(|grant| grant.name()));
    parts.join(", ")
}

/// The company that a write would change, and how the operator chose it.
#[derive(Clone, Copy)]
pub struct Target<'a> {
    pub alias: &'a Alias,
    pub named: Named,
    pub environment: QboEnvironment,
    pub realm: &'a str,
    pub grants: &'a Grants,
}

pub struct WritePermit<'a> {
    proposal: &'a Proposal,
}

impl<'a> WritePermit<'a> {
    /// Needs no network and no token, so a refusal happens before either is used.
    pub fn check(proposal: &'a Proposal, target: Target<'_>) -> Result<Self> {
        ensure!(
            target.named == Named::Flag,
            "a write must name its company in the command itself. Add `--company {}`; the \
             QBO_COMPANY variable and the single-company default do not count here",
            target.alias
        );
        proposal.check_writable(target.environment, target.realm)?;
        let needed = proposal.grant()?;
        ensure!(
            target.grants.contains(&needed),
            "{} does not allow {}. The owner can allow it with \
             `qbo company allow {} {} --apply`",
            target.alias,
            needed.name(),
            target.alias,
            needed.name()
        );
        Ok(Self { proposal })
    }

    pub fn proposal(&self) -> &'a Proposal {
        self.proposal
    }

    pub(super) fn write(&self) -> Result<Write<'a>> {
        self.proposal.write()
    }

    pub(super) fn check_endpoint(&self, environment: QboEnvironment, realm: &str) -> Result<()> {
        self.proposal.check_writable(environment, realm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{company::tests::alias, qbo::sales::Kind};
    use serde_json::{from_value, json};

    fn proposal(operation: &str, kind: Kind, environment: QboEnvironment) -> Proposal {
        from_value(json!({
            "version": 1, "environment": environment, "realm": "123", "kind": kind,
            "operation": operation, "source": {}, "review": {}, "payload": {},
        }))
        .unwrap()
    }

    fn check(proposal: &Proposal, change: impl FnOnce(&mut Target<'_>)) -> Result<(), String> {
        let (alias, grants) = (alias("acme"), Grants::from([Grant::CreateEstimate]));
        let mut target = Target {
            alias: &alias,
            named: Named::Flag,
            environment: QboEnvironment::Sandbox,
            realm: "123",
            grants: &grants,
        };
        change(&mut target);
        WritePermit::check(proposal, target)
            .map(drop)
            .map_err(|error| error.to_string())
    }

    #[test]
    fn a_granted_sandbox_write_to_the_named_company_is_permitted() {
        let proposal = proposal("create", Kind::Estimate, QboEnvironment::Sandbox);
        assert_eq!(check(&proposal, |_| ()), Ok(()));
    }

    #[test]
    fn the_company_must_be_named_in_the_command_itself() {
        let proposal = proposal("create", Kind::Estimate, QboEnvironment::Sandbox);
        for named in [Named::Variable, Named::OnlyCompany] {
            let error = check(&proposal, |target| target.named = named).unwrap_err();
            assert!(error.contains("`--company acme`"), "{error}");
        }
    }

    #[test]
    fn a_grant_covers_one_operation_on_one_kind() {
        for (operation, kind, needed) in [
            ("create", Kind::Invoice, "create-invoice"),
            ("send", Kind::Estimate, "send-estimate"),
            ("send", Kind::Invoice, "send-invoice"),
        ] {
            let proposal = proposal(operation, kind, QboEnvironment::Sandbox);
            let error = check(&proposal, |_| ()).unwrap_err();
            assert!(
                error.contains(&format!("`qbo company allow acme {needed} --apply`")),
                "{error}"
            );
        }
        let unknown = proposal("delete", Kind::Estimate, QboEnvironment::Sandbox);
        assert!(check(&unknown, |_| ()).is_err());
    }

    #[test]
    fn production_and_other_companies_are_refused_whatever_is_granted() {
        let sandbox = proposal("create", Kind::Estimate, QboEnvironment::Sandbox);
        let production = proposal("create", Kind::Estimate, QboEnvironment::Production);
        let live = |target: &mut Target<'_>| target.environment = QboEnvironment::Production;
        for error in [
            check(&production, live).unwrap_err(),
            check(&production, |_| ()).unwrap_err(),
            check(&sandbox, live).unwrap_err(),
        ] {
            assert!(error.contains("production writes"), "{error}");
        }
        let error = check(&sandbox, |target| target.realm = "456").unwrap_err();
        assert!(error.contains("company differs"), "{error}");
    }
}
