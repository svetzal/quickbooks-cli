//! Seeing, limiting and ending the connections this machine holds.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use super::{
    Alias,
    connect::{ask_a_person, details_command, text},
    select::Named,
};
use crate::{
    app::App,
    clock::{display_time, iso_time},
    config::{CompanyRecord, QboEnvironment},
    qbo::{
        contents::Contents,
        permit::{Grant, Grants, describe},
        records::company_info,
    },
    session::Session,
    table::Table,
};

struct Summary {
    alias: Alias,
    environment: QboEnvironment,
    /// Absent until the company is connected.
    grants: Option<Grants>,
    status: &'static str,
    invitation_expires_at: Option<u64>,
}

impl Summary {
    fn of(app: &App<'_>, alias: &Alias, record: &CompanyRecord) -> Result<Self> {
        let connection = app.connection(alias)?.filter(|_| record.connected);
        let status = if connection.is_some() {
            "connected"
        } else if record.connected {
            "credentials-missing"
        } else if record.invitation_pending(app.clock.now()) {
            "invited"
        } else {
            "invitation-expired"
        };
        Ok(Self {
            alias: alias.clone(),
            environment: record.environment,
            grants: connection.map(|c| c.grants),
            status,
            invitation_expires_at: record.invitation_expires_at,
        })
    }

    fn access(&self) -> String {
        self.grants.as_ref().map_or_else(|| "none".into(), describe)
    }

    fn status_text(&self) -> String {
        let link = match self.invitation_expires_at {
            Some(end) if self.status == "invited" => {
                format!(", link works until {}", display_time(end))
            }
            Some(end) if self.status == "connected" => {
                format!(", reconnection link until {}", display_time(end))
            }
            _ => String::new(),
        };
        format!("{}{link}", self.status.replace('-', " "))
    }

    fn json(&self) -> Value {
        json!({
            "name": self.alias,
            "environment": self.environment,
            "access": self.access(),
            "grants": self.grants.clone().unwrap_or_default(),
            "status": self.status,
            "invitation_expires_at": self.invitation_expires_at.map(iso_time),
        })
    }
}

pub fn list(app: &App<'_>, as_json: bool) -> Result<String> {
    let config = app.config.load()?;
    let summaries = config
        .companies
        .iter()
        .map(|(alias, record)| Summary::of(app, alias, record))
        .collect::<Result<Vec<_>>>()?;
    if as_json {
        let rows: Vec<_> = summaries.iter().map(Summary::json).collect();
        return Ok(serde_json::to_string_pretty(&rows)?);
    }
    if summaries.is_empty() {
        return Ok("No companies yet. Connect one with \
             `qbo company connect NAME --environment sandbox`, or send a client a link with \
             `qbo company invite NAME --environment production`."
            .into());
    }
    let mut table = Table::new(&["Name", "Environment", "Access", "Status"]);
    for summary in &summaries {
        table.row(vec![
            summary.alias.to_string(),
            summary.environment.to_string(),
            summary.access(),
            summary.status_text(),
        ]);
    }
    Ok(table.to_string())
}

pub async fn show(app: &App<'_>, alias: Alias, as_json: bool) -> Result<String> {
    let record = known(app, &alias)?;
    let summary = Summary::of(app, &alias, &record)?;
    let live = if record.connected {
        let connection = app.connected(&alias, &record)?;
        let realm = connection.realm_id.clone();
        let session = Session::new(app, alias.clone(), Named::Flag, connection);
        let details = company_info(&session.reader()).await?;
        Some(details.map(|info| (realm, info)))
    } else {
        None
    };
    if as_json {
        let mut value = summary.json();
        value["company"] = match live.map(Contents::if_sandbox) {
            None => Value::Null,
            Some(Some((realm, info))) => json!({"realm_id": realm, "info": info}),
            Some(None) => json!({"answered": true, "confirm_with": details_command(&alias)}),
        };
        return Ok(serde_json::to_string_pretty(&value)?);
    }
    let mut lines = vec![
        ("Name", alias.to_string()),
        ("Environment", summary.environment.to_string()),
        ("Access", summary.access()),
        ("Status", summary.status_text()),
    ];
    let mut note = String::new();
    match live.map(Contents::if_sandbox) {
        None => {}
        Some(Some((realm, info))) => lines.extend([
            ("Legal name", text(&info, "LegalName")),
            ("Company name", text(&info, "CompanyName")),
            ("Country", text(&info, "Country")),
            ("Fiscal year starts", text(&info, "FiscalYearStartMonth")),
            ("Company ID", realm),
        ]),
        Some(None) => note = format!("\n\n{}", ask_a_person(&alias)),
    }
    let lines: Vec<_> = lines
        .iter()
        .map(|(label, value)| format!("{:<20}{value}", format!("{label}:")))
        .collect();
    Ok(lines.join("\n") + &note)
}

pub async fn disconnect(app: &App<'_>, alias: Alias, apply: bool) -> Result<String> {
    let record = known(app, &alias)?;
    ensure!(
        record.connected,
        "{alias} is not connected, so there is nothing to revoke. Discard its invitation with \
         `qbo company remove {alias} --apply`"
    );
    let environment = record.environment;
    if !apply {
        return Ok(format!(
            "Would revoke Intuit's authorization for {alias} ({environment}), then remove its \
             tokens, permissions{} from this machine. QuickBooks records do not change.\n\
             Re-run with --apply to do it:\n  qbo company disconnect {alias} --apply",
            and_invitation(&record)
        ));
    }
    let _held = app.lock_company(&alias)?;
    let connection = app.connected(&alias, &record)?;
    app.broker()?
        .revoke(environment, &connection.refresh_token)
        .await
        .map_err(|error| error.explain(&alias, environment))
        .with_context(|| {
            format!(
                "the revocation was not confirmed, so the credentials for {alias} are still on \
                 this machine. Try `qbo company disconnect {alias} --apply` again, or have an \
                 admin disconnect Mojility Connect on the Integrations page in QuickBooks and \
                 then run `qbo company remove {alias} --apply`"
            )
        })?;
    app.forget_company(&alias).with_context(|| {
        format!(
            "Intuit's authorization was revoked, but local cleanup failed. Finish it with \
             `qbo company remove {alias} --apply`"
        )
    })?;
    Ok(format!(
        "Disconnected {alias}. Intuit revoked the authorization and its credentials are gone \
         from this machine."
    ))
}

pub fn remove(app: &App<'_>, alias: &Alias, apply: bool) -> Result<String> {
    let record = known(app, alias)?;
    let what = if record.connected {
        format!("tokens, permissions{}", and_invitation(&record))
    } else {
        "invitation".into()
    };
    let warning = if record.connected {
        format!(
            "This does not revoke Mojility's access at Intuit. To end it, run \
             `qbo company disconnect {alias} --apply` instead."
        )
    } else {
        "The link itself keeps working until it expires, but an approval can no longer be \
         collected."
            .into()
    };
    if !apply {
        return Ok(format!(
            "Would remove the {what} for {alias} ({}) from this machine only.\n{warning}\n\
             Re-run with --apply to do it:\n  qbo company remove {alias} --apply",
            record.environment
        ));
    }
    let _held = app.lock_company(alias)?;
    app.forget_company(alias)?;
    let warning = if record.connected {
        "This did not revoke Mojility's access at Intuit. To end it, an admin can disconnect \
         Mojility Connect on the Integrations page in QuickBooks."
            .into()
    } else {
        warning
    };
    Ok(format!(
        "Removed the {what} for {alias} from this machine.\n{warning}"
    ))
}

fn and_invitation(record: &CompanyRecord) -> &'static str {
    if record.invitation_expires_at.is_some() {
        " and pending reconnection link"
    } else {
        ""
    }
}

/// Widens what the CLI may do to a company's books, so a person must type the
/// company's name. There is no bypass, unlike other confirmations: an AI agent
/// drives this CLI, and it must not be able to raise its own permission.
pub fn allow(app: &App<'_>, alias: &Alias, kinds: &[Grant], apply: bool) -> Result<String> {
    let record = known_connected(app, alias)?;
    ensure!(
        app.connected(alias, &record)?.environment == QboEnvironment::Sandbox,
        "{alias} is a production company, and production writes stay disabled in this release. \
         Nothing changed"
    );
    let (before, after) = changed(app, alias, &record, |grants| grants.extend(kinds))?;
    if before == after {
        return Ok(format!(
            "{alias} already allows that: {}.",
            describe(&after)
        ));
    }
    let plan = plan(alias, &before, &after);
    if !apply {
        return Ok(format!(
            "{plan}\nRe-run with --apply to make this change. A person must confirm it at a \
             terminal:\n  qbo company allow {alias} {} --apply",
            names(kinds)
        ));
    }
    if !app.console.interactive() {
        bail!(
            "a person must confirm this at an interactive terminal, and there is none here. An \
             AI agent uses this tool, so it cannot widen its own permission and no flag skips \
             this step. Ask the owner to run `qbo company allow {alias} {} --apply`",
            names(kinds)
        );
    }
    app.console.notice(&plan);
    let answer = app
        .console
        .ask(&format!("Type the company name ({alias}) to allow this: "))?;
    ensure!(
        answer == alias.as_str(),
        "the name did not match; nothing changed"
    );
    let after = store_grants(app, alias, &record, |grants| grants.extend(kinds))?;
    Ok(format!("{alias} now allows: {}.", describe(&after)))
}

/// Only narrows access, so it needs no confirmation beyond `--apply`.
pub fn disallow(app: &App<'_>, alias: &Alias, kinds: &[Grant], apply: bool) -> Result<String> {
    let record = known_connected(app, alias)?;
    let narrow = |grants: &mut Grants| grants.retain(|grant| !kinds.contains(grant));
    let (before, after) = changed(app, alias, &record, narrow)?;
    if before == after {
        return Ok(format!(
            "{alias} did not allow that. Its access is: {}.",
            describe(&after)
        ));
    }
    if !apply {
        return Ok(format!(
            "{}\nRe-run with --apply to make this change:\n  qbo company disallow {alias} {} --apply",
            plan(alias, &before, &after),
            names(kinds)
        ));
    }
    let after = store_grants(app, alias, &record, narrow)?;
    Ok(format!("{alias} now allows: {}.", describe(&after)))
}

fn plan(alias: &Alias, before: &Grants, after: &Grants) -> String {
    format!(
        "Access for {alias} (sandbox) would change:\n  from: {}\n  to:   {}",
        describe(before),
        describe(after)
    )
}

fn names(kinds: &[Grant]) -> String {
    kinds
        .iter()
        .map(|kind| kind.name())
        .collect::<Vec<_>>()
        .join(" ")
}

fn changed(
    app: &App<'_>,
    alias: &Alias,
    record: &CompanyRecord,
    change: impl FnOnce(&mut Grants),
) -> Result<(Grants, Grants)> {
    let before = app.connected(alias, record)?.grants;
    let mut after = before.clone();
    change(&mut after);
    Ok((before, after))
}

/// Re-reads under the lock, so a token refreshed meanwhile is not overwritten.
fn store_grants(
    app: &App<'_>,
    alias: &Alias,
    record: &CompanyRecord,
    change: impl FnOnce(&mut Grants),
) -> Result<Grants> {
    let _held = app.lock_company(alias)?;
    let mut connection = app.connected(alias, record)?;
    change(&mut connection.grants);
    app.store_connection(alias, &connection)?;
    Ok(connection.grants)
}

fn known(app: &App<'_>, alias: &Alias) -> Result<CompanyRecord> {
    let config = app.config.load()?;
    config.companies.get(alias).cloned().with_context(|| {
        let names: Vec<_> = config.companies.keys().map(Alias::as_str).collect();
        if names.is_empty() {
            format!("no company is named {alias}; none are connected yet")
        } else {
            format!("no company is named {alias}. Known: {}", names.join(", "))
        }
    })
}

fn known_connected(app: &App<'_>, alias: &Alias) -> Result<CompanyRecord> {
    let record = known(app, alias)?;
    ensure!(
        record.connected,
        "{alias} is not connected yet, so it has no access to change"
    );
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::tests::{Machine, PRODUCTION_REALM},
        company::{
            Connection, Invitation,
            tests::{alias, connection},
        },
        http::tests::reply,
    };

    fn granted(grants: &[Grant]) -> Connection {
        Connection {
            grants: grants.iter().copied().collect(),
            ..connection("123")
        }
    }

    fn invited(name: &str, expires_at: u64) -> Machine {
        let machine = Machine::set_up();
        let app = machine.app();
        app.store_invitation(
            &alias(name),
            &Invitation {
                environment: QboEnvironment::Sandbox,
                session_id: "a".repeat(32),
                poll_secret: "poll-placeholder".into(),
                expires_at,
                url: "https://broker.invalid/invite/a".into(),
            },
        )
        .unwrap();
        app.update_config(|config| {
            config.companies.insert(
                alias(name),
                CompanyRecord {
                    environment: QboEnvironment::Sandbox,
                    connected: false,
                    invitation_expires_at: Some(expires_at),
                },
            );
            Ok(())
        })
        .unwrap();
        machine
    }

    #[test]
    fn a_list_shows_access_and_status_without_any_request() {
        let machine = invited("globex", 90_000)
            .with_company(
                "acme",
                &granted(&[Grant::SendInvoice, Grant::CreateInvoice]),
            )
            .with_company("initech", &connection("456"));
        machine
            .secrets
            .entries
            .borrow_mut()
            .remove("company/initech");
        let text = list(&machine.app(), false).unwrap();
        for expected in [
            "read, create-invoice, send-invoice",
            "invited, link works until 1970-01-02 01:00 UTC",
            "credentials missing",
        ] {
            assert!(text.contains(expected), "{text}");
        }
        let rows: Value = serde_json::from_str(&list(&machine.app(), true).unwrap()).unwrap();
        assert_eq!(
            rows[0],
            json!({"name": "acme", "environment": "sandbox",
                "access": "read, create-invoice, send-invoice",
                "grants": ["create-invoice", "send-invoice"], "status": "connected",
                "invitation_expires_at": null})
        );
        assert_eq!(rows[1]["status"], "invited");
        assert_eq!(rows[1]["invitation_expires_at"], "1970-01-02T01:00:00Z");
        assert_eq!(rows[2]["status"], "credentials-missing");
        assert!(!format!("{text}{rows}").contains("placeholder"));
        assert!(machine.broker.sent().is_empty() && machine.accounting.sent().is_empty());

        machine.clock.time.set(90_000);
        assert!(
            list(&machine.app(), false)
                .unwrap()
                .contains("invitation expired")
        );
        assert!(
            list(&Machine::new().app(), false)
                .unwrap()
                .contains("company connect")
        );
    }

    #[tokio::test]
    async fn show_adds_live_details_only_for_a_connected_company() {
        let machine = invited("globex", 90_000).with_company("acme", &connection("123"));
        machine.accounting.push([reply(
            200,
            &json!({"CompanyInfo": {"LegalName": "Acme Holdings Ltd.", "Country": "CA"}}),
        )]);
        let text = show(&machine.app(), alias("acme"), false).await.unwrap();
        for expected in ["Acme Holdings Ltd.", "CA", "read-only", "123"] {
            assert!(text.contains(expected), "{text}");
        }
        let pending = show(&machine.app(), alias("globex"), true).await.unwrap();
        let pending: Value = serde_json::from_str(&pending).unwrap();
        assert_eq!(pending["company"], Value::Null);
        assert_eq!(machine.accounting.sent().len(), 1);
    }

    #[tokio::test]
    async fn show_tests_a_production_connection_without_showing_whose_it_is() {
        for as_json in [false, true] {
            let machine = Machine::with_production_company();
            let details = json!({"LegalName": "Acme Holdings Ltd.", "Country": "Canada"});
            machine
                .accounting
                .push([reply(200, &json!({"CompanyInfo": details}))]);
            let output = show(&machine.app(), alias("acme"), as_json).await.unwrap();
            let command = "qbo records show company-info --output FILE --company acme";
            assert!(output.contains(command), "{output}");
            for private in ["Acme", "Canada", PRODUCTION_REALM] {
                assert!(!output.contains(private), "{output}");
            }
            if as_json {
                let value: Value = serde_json::from_str(&output).unwrap();
                assert_eq!(value["company"]["answered"], true);
            } else {
                assert!(output.contains("the connection works"), "{output}");
            }
            assert_eq!(machine.accounting.sent().len(), 1);
        }
    }

    #[tokio::test]
    async fn disconnect_previews_then_revokes_before_removing_anything() {
        let machine = Machine::set_up().with_company("acme", &connection("123"));
        let app = machine.app();
        let plan = disconnect(&app, alias("acme"), false).await.unwrap();
        assert!(plan.contains("Would revoke") && plan.contains("--apply"));
        assert!(machine.broker.sent().is_empty());
        assert!(machine.stored("acme").is_some());

        machine
            .broker
            .push([reply(200, &json!({"status": "revoked"}))]);
        disconnect(&app, alias("acme"), true).await.unwrap();
        assert_eq!(
            machine.broker.body(0),
            json!({"environment": "sandbox", "refresh_token": "stored-refresh-placeholder"})
        );
        assert!(machine.stored("acme").is_none() && machine.record("acme").is_none());
    }

    #[tokio::test]
    async fn an_unconfirmed_revocation_keeps_the_credentials_and_is_not_repeated() {
        for answer in [
            Some(reply(502, &json!({"error": "revoke_failed"}))),
            Some(reply(403, &json!({"error": "operator_key_rejected"}))),
            Some(reply(200, &json!({"status": "unknown"}))),
            None,
        ] {
            let machine = Machine::set_up().with_company("acme", &connection("123"));
            machine
                .broker
                .replies
                .borrow_mut()
                .push_back(answer.ok_or_else(|| anyhow::anyhow!("no answer from broker.invalid")));
            let error = disconnect(&machine.app(), alias("acme"), true)
                .await
                .unwrap_err();
            let message = format!("{error:#}");
            assert!(message.contains("still on this machine"), "{message}");
            assert!(!message.contains("placeholder"), "{message}");
            assert!(machine.stored("acme").is_some());
            assert_eq!(machine.broker.sent().len(), 1);
        }
    }

    #[tokio::test]
    async fn failed_cleanup_after_a_revocation_points_to_remove() {
        let machine = Machine::set_up().with_company("acme", &connection("123"));
        machine
            .broker
            .push([reply(200, &json!({"status": "revoked"}))]);
        machine.secrets.refuse_deletes.set(true);
        let error = disconnect(&machine.app(), alias("acme"), true)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("qbo company remove acme --apply")
        );
    }

    #[test]
    fn remove_is_local_and_says_so() {
        let machine = invited("globex", 90_000).with_company("acme", &connection("123"));
        let app = machine.app();
        for (name, warning) in [
            ("acme", "does not revoke"),
            ("globex", "link itself keeps working"),
        ] {
            let plan = remove(&app, &alias(name), false).unwrap();
            assert!(plan.contains(warning), "{plan}");
            assert!(machine.record(name).is_some());
            remove(&app, &alias(name), true).unwrap();
            assert!(machine.record(name).is_none());
        }
        assert_eq!(
            machine.secrets.entries.borrow().keys().collect::<Vec<_>>(),
            ["operator-key"]
        );
        assert!(machine.broker.sent().is_empty());
        let error = remove(&app, &alias("acme"), true).unwrap_err();
        assert!(error.to_string().contains("no company is named acme"));
    }

    #[test]
    fn a_damaged_entry_can_still_be_removed() {
        let machine = Machine::set_up().with_company("acme", &connection("123"));
        machine
            .secrets
            .entries
            .borrow_mut()
            .insert("company/acme".into(), "damaged-placeholder".into());
        let error = list(&machine.app(), false).unwrap_err().to_string();
        assert!(error.contains("company remove acme"), "{error}");
        assert!(!error.contains("placeholder"), "{error}");
        remove(&machine.app(), &alias("acme"), true).unwrap();
    }

    #[test]
    fn allowing_a_write_needs_apply_a_terminal_and_the_typed_name() {
        let machine = Machine::set_up().with_company("acme", &connection("123"));
        let app = machine.app();
        let wanted = [Grant::CreateEstimate];
        let grants = || machine.stored("acme").unwrap().grants;

        machine.console.answer.replace(Some("acme".into()));
        let plan = allow(&app, &alias("acme"), &wanted, false).unwrap();
        assert!(plan.contains("to:   read, create-estimate"), "{plan}");
        assert!(machine.notices().is_empty(), "a preview asks nothing");

        machine.console.answer.replace(None);
        let error = allow(&app, &alias("acme"), &wanted, true).unwrap_err();
        assert!(error.to_string().contains("interactive terminal"));

        for wrong in ["", "yes", "Acme"] {
            machine.console.answer.replace(Some(wrong.into()));
            assert!(allow(&app, &alias("acme"), &wanted, true).is_err());
        }
        assert!(grants().is_empty());

        machine.console.answer.replace(Some("acme".into()));
        allow(&app, &alias("acme"), &wanted, true).unwrap();
        assert_eq!(grants(), Grants::from([Grant::CreateEstimate]));
        assert_eq!(
            machine.stored("acme").unwrap().refresh_token,
            "stored-refresh-placeholder"
        );
    }

    #[test]
    fn production_can_never_be_allowed_a_write() {
        let mut production = connection("123");
        production.environment = QboEnvironment::Production;
        let machine = Machine::set_up().with_company("acme", &production);
        machine.console.answer.replace(Some("acme".into()));
        for apply in [false, true] {
            let error =
                allow(&machine.app(), &alias("acme"), &[Grant::SendInvoice], apply).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("production writes stay disabled")
            );
        }
        // Editing the plaintext configuration does not turn it into a sandbox.
        machine
            .config
            .saved
            .borrow_mut()
            .companies
            .get_mut(&alias("acme"))
            .unwrap()
            .environment = QboEnvironment::Sandbox;
        let error = allow(&machine.app(), &alias("acme"), &[Grant::SendInvoice], true).unwrap_err();
        assert!(error.to_string().contains("edited the configuration"));
        assert!(machine.stored("acme").unwrap().grants.is_empty());
    }

    #[test]
    fn disallowing_needs_apply_but_nobody_at_the_terminal() {
        let machine = Machine::set_up().with_company(
            "acme",
            &granted(&[Grant::CreateEstimate, Grant::SendEstimate]),
        );
        let app = machine.app();
        let plan = disallow(&app, &alias("acme"), &[Grant::SendEstimate], false).unwrap();
        assert!(plan.contains("to:   read, create-estimate"), "{plan}");
        assert_eq!(machine.stored("acme").unwrap().grants.len(), 2);
        disallow(&app, &alias("acme"), &[Grant::SendEstimate], true).unwrap();
        assert_eq!(
            machine.stored("acme").unwrap().grants,
            Grants::from([Grant::CreateEstimate])
        );
    }
}
