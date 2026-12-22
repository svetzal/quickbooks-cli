//! The `qbo document` commands: plan a sale, read the plan, then execute it.
use anyhow::Result;

use super::{
    api::Writer,
    permit::{Target, WritePermit},
    sales::{
        Kind, Proposal, Sale, Sales, execute as execute_permitted,
        journal::{Journal, Outcome},
    },
};
use crate::{
    app::App,
    company::{Alias, Connection, select::Named},
    session::Session,
};

pub async fn plan(
    session: &Session<'_>,
    journal: &Journal<'_>,
    kind: Kind,
    sale: Sale,
) -> Result<String> {
    let proposal = Sales::new(session.reader())?.prepare(kind, sale).await?;
    save(session, journal, &proposal)
}

pub async fn plan_send(
    session: &Session<'_>,
    journal: &Journal<'_>,
    kind: Kind,
    id: &str,
    recipient: &str,
) -> Result<String> {
    let proposal = Sales::new(session.reader())?
        .prepare_send(kind, id, recipient)
        .await?;
    save(session, journal, &proposal)
}

fn save(session: &Session<'_>, journal: &Journal<'_>, proposal: &Proposal) -> Result<String> {
    let digest = journal.save(proposal)?;
    Ok(format!(
        "{}\n\nSaved. Nothing was created or sent.\n{}",
        proposal.display()?,
        next_step(proposal, &digest, session.target())
    ))
}

/// Shows a saved proposal and what has happened to it, without any request.
pub fn preview(
    app: &App<'_>,
    journal: &Journal<'_>,
    digest: &str,
    named: Option<&Alias>,
) -> Result<String> {
    let proposal = journal.load(digest)?;
    let next = match journal.outcome(digest)? {
        Outcome::NotAttempted => match owner(app, &proposal, named)? {
            Some((alias, connection)) => next_step(
                &proposal,
                digest,
                Target {
                    alias: &alias,
                    named: Named::Flag,
                    environment: connection.environment,
                    realm: &connection.realm_id,
                    grants: &connection.grants,
                },
            ),
            None => {
                "It cannot be executed now: its company is not connected on this machine.".into()
            }
        },
        Outcome::Unknown | Outcome::Confirmed(_) => "Running it again sends nothing.".into(),
    };
    Ok(format!(
        "{}\n\nJournal: {}\n{next}",
        proposal.display()?,
        journal.describe(digest)?
    ))
}

/// The company named on the command line, or else the one the proposal is for.
fn owner(
    app: &App<'_>,
    proposal: &Proposal,
    named: Option<&Alias>,
) -> Result<Option<(Alias, Connection)>> {
    let config = app.config.load()?;
    for alias in config.connected() {
        if named.is_some_and(|named| named != alias) {
            continue;
        }
        if let Some(connection) = app.connection(alias)?
            && (named.is_some()
                || proposal.belongs_to(connection.environment, &connection.realm_id))
        {
            return Ok(Some((alias.clone(), connection)));
        }
    }
    Ok(None)
}

fn next_step(proposal: &Proposal, digest: &str, target: Target<'_>) -> String {
    let alias = target.alias;
    // The command below names the company, so the check assumes that much.
    let target = Target {
        named: Named::Flag,
        ..target
    };
    match WritePermit::check(proposal, target) {
        Ok(_) => format!(
            "To execute exactly this proposal, review every value above and re-run with --apply:\n  \
             qbo document execute {digest} --company {alias} --apply"
        ),
        Err(refusal) => format!("It cannot be executed now: {refusal}."),
    }
}

/// Executes one saved proposal. Every local check comes before the first request,
/// including the one that would refresh a token.
pub async fn execute(session: &Session<'_>, journal: &Journal<'_>, digest: &str) -> Result<String> {
    let proposal = journal.load(digest)?;
    let permit = WritePermit::check(&proposal, session.target())?;
    if let Some(document) = journal.result(digest)? {
        return Ok(format!(
            "Already confirmed earlier; nothing was sent now. {}",
            proposal.outcome(&document)
        ));
    }
    let writer = Writer::new(session.endpoint(), &permit)?;
    let document = execute_permitted(&writer, journal).await?;
    Ok(proposal.outcome(&document))
}

pub async fn reconcile(
    session: &Session<'_>,
    journal: &Journal<'_>,
    digest: &str,
    id: &str,
) -> Result<String> {
    let proposal = journal.load(digest)?;
    let document = Sales::new(session.reader())?
        .reconcile(&proposal, journal, id)
        .await?;
    Ok(format!(
        "Recorded what QuickBooks shows; nothing was sent. {}",
        proposal.outcome(&document)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::tests::Machine,
        company::tests::{alias, connection},
        qbo::{
            permit::Grant,
            sales::{journal::tests::FakeRecords, tests::ContractTransport},
        },
    };

    struct Bench {
        machine: Machine,
        quickbooks: ContractTransport,
        records: FakeRecords,
    }

    impl Bench {
        fn new(grants: &[Grant]) -> Self {
            let mut connection = connection("123");
            connection.grants = grants.iter().copied().collect();
            Self {
                machine: Machine::set_up().with_company("acme", &connection),
                quickbooks: ContractTransport::new(),
                records: FakeRecords::default(),
            }
        }

        fn app(&self) -> App<'_> {
            App {
                accounting_http: &self.quickbooks,
                ..self.machine.app()
            }
        }

        async fn planned(&self) -> String {
            let app = self.app();
            let journal = Journal::new(&self.records);
            let sale = self.quickbooks.sale(Kind::Estimate);
            let output = plan(
                &session(&app, Named::OnlyCompany),
                &journal,
                Kind::Estimate,
                sale,
            )
            .await
            .unwrap();
            assert!(output.contains("Nothing was created or sent"), "{output}");
            let digest = output
                .split_once("Digest: ")
                .and_then(|(_, rest)| rest.split_whitespace().next())
                .unwrap();
            digest.into()
        }
    }

    fn session<'a>(app: &'a App<'a>, named: Named) -> Session<'a> {
        let connection = app.connection(&alias("acme")).unwrap().unwrap();
        Session::new(app, alias("acme"), named, connection)
    }

    #[tokio::test]
    async fn the_preview_is_offline_and_gives_the_exact_command() {
        let bench = Bench::new(&[Grant::CreateEstimate]);
        let digest = bench.planned().await;
        let requests = bench.quickbooks.requests.borrow().len();
        let output = preview(&bench.app(), &Journal::new(&bench.records), &digest, None).unwrap();
        for expected in [
            "create estimate",
            "not executed yet",
            &format!("qbo document execute {digest} --company acme --apply"),
        ] {
            assert!(output.contains(expected), "{output}");
        }
        assert_eq!(bench.quickbooks.requests.borrow().len(), requests);
        assert!(bench.machine.broker.sent().is_empty());
    }

    #[tokio::test]
    async fn the_preview_names_what_stands_in_the_way() {
        let bench = Bench::new(&[]);
        let digest = bench.planned().await;
        let journal = Journal::new(&bench.records);
        let output = preview(&bench.app(), &journal, &digest, None).unwrap();
        assert!(
            output.contains("qbo company allow acme create-estimate --apply"),
            "{output}"
        );
        assert!(!output.contains("--company acme --apply"), "{output}");

        bench.app().forget_company(&alias("acme")).unwrap();
        let output = preview(&bench.app(), &journal, &digest, None).unwrap();
        assert!(output.contains("not connected on this machine"), "{output}");
    }

    #[tokio::test]
    async fn a_saved_proposal_for_a_production_company_is_refused_and_not_shown() {
        let bench = Bench::new(&[Grant::CreateEstimate]);
        let digest = bench.planned().await;
        let journal = Journal::new(&bench.records);
        // Earlier releases could save one.
        let mut proposal = serde_json::to_value(journal.load(&digest).unwrap()).unwrap();
        proposal["environment"] = "production".into();
        let proposal: Proposal = serde_json::from_value(proposal).unwrap();
        let digest = journal.save(&proposal).unwrap();
        let requests = bench.quickbooks.requests.borrow().len();
        let app = bench.app();
        let session = session(&app, Named::Flag);
        for result in [
            preview(&app, &journal, &digest, None),
            preview(&app, &journal, &digest, Some(&alias("acme"))),
            execute(&session, &journal, &digest).await,
            reconcile(&session, &journal, &digest, "90").await,
        ] {
            let error = format!("{:#}", result.unwrap_err());
            assert!(error.contains("sandbox companies only"), "{error}");
            assert!(!error.contains("Review Customer"), "{error}");
        }
        assert_eq!(bench.quickbooks.requests.borrow().len(), requests);
    }

    #[tokio::test]
    async fn a_refused_execution_neither_refreshes_a_token_nor_sends_anything() {
        for (grants, named) in [
            (&[][..], Named::Flag),
            (&[Grant::SendEstimate, Grant::CreateInvoice], Named::Flag),
            (&[Grant::CreateEstimate], Named::Variable),
            (&[Grant::CreateEstimate], Named::OnlyCompany),
        ] {
            let bench = Bench::new(grants);
            let digest = bench.planned().await;
            let requests = bench.quickbooks.requests.borrow().len();
            // Expired, so that the first use of the token would call the broker.
            bench.machine.clock.time.set(1_000_000);
            let app = bench.app();
            let journal = Journal::new(&bench.records);
            assert!(
                execute(&session(&app, named), &journal, &digest)
                    .await
                    .is_err()
            );
            assert_eq!(bench.quickbooks.requests.borrow().len(), requests);
            assert!(bench.machine.broker.sent().is_empty());
        }
    }

    #[tokio::test]
    async fn an_applied_proposal_is_created_once_and_then_only_reported() {
        let bench = Bench::new(&[Grant::CreateEstimate]);
        let digest = bench.planned().await;
        let app = bench.app();
        let journal = Journal::new(&bench.records);
        let session = session(&app, Named::Flag);
        let output = execute(&session, &journal, &digest).await.unwrap();
        assert!(output.starts_with("Created estimate 90"), "{output}");
        let requests = bench.quickbooks.requests.borrow().len();
        let output = execute(&session, &journal, &digest).await.unwrap();
        assert!(output.contains("nothing was sent now"), "{output}");
        assert_eq!(bench.quickbooks.requests.borrow().len(), requests);
        let output = preview(&app, &journal, &digest, None).unwrap();
        assert!(output.contains("confirmed"), "{output}");
    }

    #[tokio::test]
    async fn an_unconfirmed_write_is_never_repeated_and_says_what_to_do() {
        let bench = Bench::new(&[Grant::CreateEstimate]);
        let digest = bench.planned().await;
        let app = bench.app();
        let journal = Journal::new(&bench.records);
        let session = session(&app, Named::Flag);
        bench.quickbooks.fail_post.set(true);
        for _ in 0..2 {
            let error = execute(&session, &journal, &digest).await.unwrap_err();
            assert!(
                format!("{error:#}").contains(&format!("qbo document reconcile {digest}")),
                "{error:#}"
            );
        }
        assert_eq!(bench.quickbooks.writes(), 1);
        let output = reconcile(&session, &journal, &digest, "90").await.unwrap();
        assert!(output.contains("Created estimate 90"), "{output}");
        assert_eq!(bench.quickbooks.writes(), 1);
    }
}
