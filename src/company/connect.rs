//! Connecting a company: approve it here and now, or send a client a link and
//! collect the result later.
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

use super::{Alias, Connection, Invitation};
use crate::{
    app::App,
    broker::{Broker, BrokerError, Delivered, Delivery, Poll},
    clock::display_time,
    config::{CompanyRecord, QboEnvironment},
    qbo::{
        api::printable,
        permit::{Grants, describe},
        records::company_info,
    },
    session::Session,
};

pub async fn connect(
    app: &App<'_>,
    alias: Alias,
    environment: Option<QboEnvironment>,
    open_browser: bool,
) -> Result<String> {
    let record = app.config.load()?.companies.get(&alias).cloned();
    if let Some(record) = &record {
        check_environment(&alias, record, environment)?;
        if record.invitation_pending(app.clock.now()) {
            return collect(app, alias).await;
        }
    }
    let environment = environment.with_context(|| {
        format!(
            "say which kind of company {alias} is: `qbo company connect {alias} --environment \
             sandbox` or `--environment production`"
        )
    })?;
    let broker = app.broker()?;
    let explain = |error: BrokerError| error.explain(&alias, environment);
    let session = broker
        .create(environment, Delivery::Now)
        .await
        .map_err(explain)?;
    app.console.notice(&format!(
        "Approve access on Intuit's page:\n{}\n",
        session.authorization_url
    ));
    if open_browser
        && app
            .console
            .open_browser(&session.authorization_url)
            .is_err()
    {
        app.console
            .notice("Could not open a browser. Open the address above yourself.");
    }
    app.console
        .notice("Waiting up to 10 minutes for the approval...");
    let delivered = broker.wait(&session).await.map_err(explain)?;
    adopt(app, &broker, alias, environment, delivered).await
}

pub async fn invite(app: &App<'_>, alias: Alias, environment: QboEnvironment) -> Result<String> {
    if let Some(record) = app.config.load()?.companies.get(&alias) {
        check_environment(&alias, record, Some(environment))?;
        if record.invitation_pending(app.clock.now())
            && let Some(pending) = app.invitation(&alias)?
        {
            return Ok(format!(
                "{alias} already has a link that works. Nothing new was created.\n\n{}",
                invitation_text(&alias, &pending)
            ));
        }
    }
    let session = app
        .broker()?
        .create(environment, Delivery::Invitation)
        .await
        .map_err(|error| error.explain(&alias, environment))?;
    let invitation = Invitation {
        environment,
        session_id: session.session_id,
        poll_secret: session.poll_secret,
        expires_at: session.expires_at,
        url: session
            .invitation_url
            .context("the broker returned no invitation link")?,
    };
    let _held = app.lock_company(&alias)?;
    app.store_invitation(&alias, &invitation)?;
    app.update_config(|config| {
        config
            .companies
            .entry(alias.clone())
            .or_insert(CompanyRecord {
                environment,
                connected: false,
                invitation_expires_at: None,
            })
            .invitation_expires_at = Some(invitation.expires_at);
        Ok(())
    })?;
    Ok(format!(
        "Created a connection link for {alias} ({environment}).\n\n{}",
        invitation_text(&alias, &invitation)
    ))
}

fn invitation_text(alias: &Alias, invitation: &Invitation) -> String {
    let expiry = display_time(invitation.expires_at);
    format!(
        "Send this link to a primary admin or company admin of that company:\n  {}\n\n\
         It works until {expiry}. After the client approves, and before then, collect the \
         connection:\n  qbo company connect {alias}",
        invitation.url
    )
}

/// Asks once whether the client has approved, and takes the tokens if so.
async fn collect(app: &App<'_>, alias: Alias) -> Result<String> {
    let invitation = app.invitation(&alias)?.with_context(|| {
        format!(
            "the secret store has no invitation for {alias}. Clear it with \
             `qbo company remove {alias} --apply` and send a new one"
        )
    })?;
    let environment = invitation.environment;
    let broker = app.broker()?;
    match broker
        .poll(&invitation.session_id, &invitation.poll_secret)
        .await
    {
        Ok(Poll::Pending) => bail!(
            "{alias} is still pending: the client has not approved the link yet. It works until \
             {}. Show it again with `qbo company invite {alias} --environment {environment}`",
            display_time(invitation.expires_at)
        ),
        Ok(Poll::Delivered(delivered)) => {
            // The tokens come only once, so they are kept before anything else can fail.
            let result = adopt(app, &broker, alias.clone(), environment, delivered).await;
            let forgotten = app.forget_invitation(&alias);
            let output = result?;
            forgotten?;
            Ok(output)
        }
        Err(BrokerError::SessionEnded(reason)) => {
            app.forget_invitation(&alias)?;
            bail!(
                "the invitation for {alias} can no longer be collected: {reason}. Send a new one \
                 with `qbo company invite {alias} --environment {environment}`"
            )
        }
        Err(error) => Err(error.explain(&alias, environment)),
    }
}

fn check_environment(
    alias: &Alias,
    record: &CompanyRecord,
    wanted: Option<QboEnvironment>,
) -> Result<()> {
    ensure!(
        wanted.is_none_or(|wanted| wanted == record.environment),
        "{alias} is already the name of a {} company. Choose another name for this one",
        record.environment
    );
    Ok(())
}

/// Why newly approved tokens were not kept.
enum Refusal {
    /// The same books are connected under another name. Revoking the new tokens
    /// would end Intuit's permission for that connection too.
    SameCompanyAs(Alias),
    /// The name belongs to different books, so the new permission stands alone.
    NameTaken,
}

/// Keeps delivered tokens under a name, or refuses without touching what works.
async fn adopt(
    app: &App<'_>,
    broker: &Broker<'_>,
    alias: Alias,
    environment: QboEnvironment,
    delivered: Delivered,
) -> Result<String> {
    ensure!(
        delivered.environment == environment,
        "the broker returned a {} connection for a {environment} request; nothing was stored",
        delivered.environment
    );
    ensure!(
        (1..=32).contains(&delivered.realm_id.len())
            && delivered.realm_id.bytes().all(|b| b.is_ascii_digit()),
        "the broker returned an invalid company ID; nothing was stored"
    );
    match keep(app, &alias, &delivered)? {
        Ok(connection) => confirm(app, alias, connection).await,
        Err(Refusal::SameCompanyAs(other)) => bail!(
            "that QuickBooks company is already connected as {other}, so nothing was stored for \
             {alias} and {other} is unchanged. Use `--company {other}`. Do not disconnect \
             Mojility Connect in QuickBooks to undo this approval: that would end {other} as well"
        ),
        Err(Refusal::NameTaken) => {
            let undone = match broker.revoke(environment, &delivered.refresh_token).await {
                Ok(()) => "The new approval was revoked.",
                Err(_) => {
                    "The new approval could not be revoked. Ask that company's admin to \
                     disconnect Mojility Connect from the Integrations page in QuickBooks."
                }
            };
            bail!(
                "{alias} is already connected to a different QuickBooks company, and that \
                 connection is unchanged. {undone} Use another name, or first run \
                 `qbo company disconnect {alias} --apply`"
            )
        }
    }
}

fn keep(
    app: &App<'_>,
    alias: &Alias,
    delivered: &Delivered,
) -> Result<Result<Connection, Refusal>> {
    let _held = app.lock_company(alias)?;
    let stored = app.connection(alias)?;
    // Checked and recorded under one lock, so two commands cannot both claim a company.
    app.update_config(|config| {
        for (other, record) in &config.companies {
            if other != alias
                && record.connected
                && record.environment == delivered.environment
                && app
                    .connection(other)?
                    .is_some_and(|c| c.realm_id == delivered.realm_id)
            {
                return Ok(Err(Refusal::SameCompanyAs(other.clone())));
            }
        }
        let current = stored.filter(|_| {
            config
                .companies
                .get(alias)
                .is_some_and(|record| record.connected)
        });
        if current
            .as_ref()
            .is_some_and(|c| c.realm_id != delivered.realm_id)
        {
            return Ok(Err(Refusal::NameTaken));
        }
        let connection = Connection {
            environment: delivered.environment,
            realm_id: delivered.realm_id.clone(),
            access_token: delivered.access_token.clone(),
            access_expires_at: app.clock.now() + delivered.expires_in,
            refresh_token: delivered.refresh_token.clone(),
            // Reconnecting the same books under the same name keeps what the owner allowed.
            grants: current.map_or_else(Grants::new, |c| c.grants),
        };
        app.store_connection(alias, &connection).context(
            "Intuit approved the connection, but the tokens could not be stored. Fix the secret \
             store and connect again",
        )?;
        config.companies.insert(
            alias.clone(),
            CompanyRecord {
                environment: delivered.environment,
                connected: true,
                invitation_expires_at: None,
            },
        );
        Ok(Ok(connection))
    })
}

/// Has the operator check which books were approved, because the person at
/// Intuit's page chose them.
async fn confirm(app: &App<'_>, alias: Alias, connection: Connection) -> Result<String> {
    let environment = connection.environment;
    let access = describe(&connection.grants);
    let session = Session::new(app, alias.clone(), super::select::Named::Flag, connection);
    let company = company_info(&session.reader()).await.with_context(|| {
        format!(
            "{alias} is connected and its tokens are stored, but its details could not be read. \
             Check that it is the right company with `qbo company show {alias}`"
        )
    })?;
    let Some(company) = company.if_sandbox() else {
        return Ok(format!(
            "Connected {alias}.\n\n\
             Environment:  {environment}\n\
             Access:       {access}\n\n\
             {}\n\n\
             If it is not the right company, run `qbo company disconnect {alias} --apply`.",
            ask_a_person(&alias)
        ));
    };
    Ok(format!(
        "Connected {alias}.\n\n\
         Legal name:   {}\n\
         Company name: {}\n\
         Country:      {}\n\
         Environment:  {environment}\n\
         Access:       {access}\n\n\
         Check that this is the right company. If it is not, run \
         `qbo company disconnect {alias} --apply`.",
        text(&company, "LegalName"),
        text(&company, "CompanyName"),
        text(&company, "Country"),
    ))
}

/// Writes the details of a production company to a file, for a person to read.
pub fn details_command(alias: &Alias) -> String {
    format!("qbo records show company-info --output FILE --company {alias}")
}

/// What to say in place of a production company's details, once they were read.
pub fn ask_a_person(alias: &Alias) -> String {
    format!(
        "QuickBooks answered, so the connection works. The details of a production company are \
         not printed. Ask a person to confirm that it is the right company, from the file that \
         this writes:\n  {}",
        details_command(alias)
    )
}

pub fn text(value: &Value, name: &str) -> String {
    value[name]
        .as_str()
        .map_or_else(|| "not given".into(), printable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::tests::{Machine, NOW, PRODUCTION_REALM, SANDBOX},
        company::tests::{alias, connection},
        http::{Reply, tests::reply},
        qbo::permit::Grant,
    };
    use serde_json::json;

    const SESSION: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn case(name: &str) -> Reply {
        let contract: Value =
            serde_json::from_str(include_str!("../../contracts/broker-v3.json")).unwrap();
        let case = contract["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == name)
            .unwrap();
        reply(
            u16::try_from(case["response"]["status"].as_u64().unwrap()).unwrap(),
            &case["response"]["body"],
        )
    }

    fn company_reply() -> Reply {
        reply(
            200,
            &json!({"CompanyInfo": {"LegalName": "Acme Holdings Ltd.", "CompanyName": "Acme",
                "Country": "CA"}}),
        )
    }

    async fn connect_now(machine: &Machine, name: &str) -> Result<String> {
        connect(&machine.app(), alias(name), Some(SANDBOX), true).await
    }

    #[tokio::test]
    async fn connecting_stores_tokens_and_shows_the_company_to_check() {
        let machine = Machine::set_up();
        machine
            .broker
            .push([case("create"), case("pending"), case("delivery")]);
        machine.accounting.push([company_reply()]);
        let output = connect_now(&machine, "acme").await.unwrap();
        for expected in [
            "Acme Holdings Ltd.",
            "CA",
            "sandbox",
            "read-only",
            "right company",
        ] {
            assert!(output.contains(expected), "{output}");
        }
        assert_eq!(
            machine.broker.body(0),
            json!({"environment": "sandbox", "delivery": "now"})
        );
        assert!(machine.console.opened.borrow()[0].starts_with("https://appcenter.intuit.com/"));
        let stored = machine.stored("acme").unwrap();
        assert_eq!(stored.realm_id, "123");
        assert_eq!(stored.access_expires_at, NOW + 3_600);
        assert!(stored.grants.is_empty());
        assert!(machine.record("acme").unwrap().connected);
        // Nothing readable outside the secret store names the company ID or a token.
        let everything = format!(
            "{output}{}{}",
            machine.notices(),
            toml::to_string(&*machine.config.saved.borrow()).unwrap()
        );
        assert!(!everything.contains("placeholder"), "{everything}");
        assert!(!everything.contains(&"b".repeat(40)), "{everything}");
        assert_eq!(machine.accounting.sent().len(), 1);
    }

    #[tokio::test]
    async fn a_production_company_is_read_but_its_details_are_not_printed() {
        let delivery = || {
            let mut delivery = case("delivery");
            let mut body: Value = serde_json::from_slice(&delivery.body).unwrap();
            body["environment"] = json!("production");
            body["realm_id"] = json!(PRODUCTION_REALM);
            delivery.body = serde_json::to_vec(&body).unwrap();
            delivery
        };
        let fault = json!({"Fault": {"Error": [{"code": "610", "Message": "Object Not Found",
            "Detail": "Acme Holdings Ltd."}]}});
        for invited in [false, true] {
            for (answer, succeeds) in [(company_reply(), true), (reply(400, &fault), false)] {
                let machine = Machine::set_up();
                let app = machine.app();
                let production = QboEnvironment::Production;
                if invited {
                    machine.broker.push([case("create-invitation")]);
                    invite(&app, alias("acme"), production).await.unwrap();
                } else {
                    machine.broker.push([case("create")]);
                }
                machine.broker.push([delivery()]);
                machine.accounting.push([answer]);
                let result = connect(&app, alias("acme"), Some(production), true).await;
                assert_eq!(result.is_ok(), succeeds);
                assert_eq!(machine.accounting.sent().len(), 1);
                let output = result.unwrap_or_else(|error| format!("{error:#}"));
                if succeeds {
                    for expected in [
                        "Connected acme",
                        "the connection works",
                        "qbo records show company-info --output FILE --company acme",
                    ] {
                        assert!(output.contains(expected), "{output}");
                    }
                }
                let printed = output + &machine.notices();
                for private in ["Acme", PRODUCTION_REALM, "Country"] {
                    assert!(!printed.contains(private), "{private} in {printed}");
                }
            }
        }
    }

    #[tokio::test]
    async fn an_environment_is_required_without_an_invitation() {
        let machine = Machine::set_up();
        let error = connect(&machine.app(), alias("acme"), None, false)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("--environment"), "{error}");
        assert!(machine.broker.sent().is_empty());
    }

    #[tokio::test]
    async fn a_machine_without_setup_is_told_to_run_it() {
        let machine = Machine::new();
        let error = connect_now(&machine, "acme").await.unwrap_err();
        assert!(error.to_string().contains("qbo setup"), "{error}");
    }

    #[tokio::test]
    async fn books_already_connected_under_another_name_are_refused_and_not_revoked() {
        let machine = Machine::set_up().with_company("globex", &connection("123"));
        machine.broker.push([case("create"), case("delivery")]);
        let error = connect_now(&machine, "acme").await.unwrap_err().to_string();
        assert!(error.contains("already connected as globex"), "{error}");
        assert!(error.contains("would end globex as well"), "{error}");
        assert_eq!(machine.broker.sent().len(), 2, "revoking would end globex");
        assert!(machine.record("acme").is_none());
        assert!(machine.stored("acme").is_none());
        assert_eq!(
            machine.stored("globex").unwrap().refresh_token,
            "stored-refresh-placeholder"
        );
    }

    #[tokio::test]
    async fn the_same_books_in_the_other_environment_are_a_different_company() {
        let mut production = connection("123");
        production.environment = QboEnvironment::Production;
        let machine = Machine::set_up().with_company("globex", &production);
        machine.broker.push([case("create"), case("delivery")]);
        machine.accounting.push([company_reply()]);
        connect_now(&machine, "acme").await.unwrap();
        let error = connect_now(&machine, "globex").await.unwrap_err();
        assert!(error.to_string().contains("production"), "{error}");
    }

    #[tokio::test]
    async fn a_name_used_for_other_books_is_refused_and_the_new_approval_revoked() {
        for (answer, expected) in [
            ("revoke", "The new approval was revoked"),
            ("revoke-upstream-failure", "could not be revoked"),
        ] {
            let machine = Machine::set_up().with_company("acme", &connection("999"));
            machine
                .broker
                .push([case("create"), case("delivery"), case(answer)]);
            let error = connect_now(&machine, "acme").await.unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
            assert!(error.contains("qbo company disconnect acme"), "{error}");
            assert_eq!(
                machine.broker.body(2)["refresh_token"],
                "test-refresh-placeholder",
                "only the new tokens may be revoked"
            );
            let kept = machine.stored("acme").unwrap();
            assert_eq!(kept.realm_id, "999");
            assert_eq!(kept.refresh_token, "stored-refresh-placeholder");
        }
    }

    #[tokio::test]
    async fn reconnecting_the_same_books_replaces_tokens_and_keeps_grants() {
        let mut existing = connection("123");
        existing.grants.insert(Grant::CreateEstimate);
        let machine = Machine::set_up().with_company("acme", &existing);
        machine.broker.push([case("create"), case("delivery")]);
        machine.accounting.push([company_reply()]);
        let output = connect_now(&machine, "acme").await.unwrap();
        assert!(output.contains("read, create-estimate"), "{output}");
        let stored = machine.stored("acme").unwrap();
        assert_eq!(stored.refresh_token, "test-refresh-placeholder");
    }

    #[tokio::test]
    async fn a_connection_whose_details_cannot_be_read_is_kept_and_reported() {
        let machine = Machine::set_up();
        machine.broker.push([case("create"), case("delivery")]);
        machine.accounting.push([reply(400, &json!({}))]);
        let error = connect_now(&machine, "acme").await.unwrap_err();
        assert!(error.to_string().contains("qbo company show acme"));
        assert!(machine.stored("acme").is_some());
    }

    #[tokio::test]
    async fn an_invitation_prints_the_link_and_is_collected_later() {
        let machine = Machine::set_up();
        let app = machine.app();
        machine.broker.push([case("create-invitation")]);
        let output = invite(&app, alias("acme"), SANDBOX).await.unwrap();
        let link = format!("https://broker.invalid/invite/{SESSION}");
        assert!(output.contains(&link), "{output}");
        assert!(output.contains("1970-01-08 00:16 UTC"), "{output}");
        assert!(!output.contains("bbbb"), "the poll secret is private");
        let saved = toml::to_string(&*machine.config.saved.borrow()).unwrap();
        assert!(saved.contains("605800"), "{saved}");
        assert!(!saved.contains(SESSION), "{saved}");
        assert!(!machine.record("acme").unwrap().connected);

        // Asking again shows the same link instead of abandoning the first one.
        let again = invite(&app, alias("acme"), SANDBOX).await.unwrap();
        assert!(again.contains(&link) && again.contains("Nothing new"));
        assert_eq!(machine.broker.sent().len(), 1);

        machine.broker.push([case("pending")]);
        let error = connect(&app, alias("acme"), None, true).await.unwrap_err();
        assert!(error.to_string().contains("still pending"), "{error}");
        assert!(machine.clock.sleeps.borrow().is_empty(), "asked only once");
        assert!(machine.record("acme").is_some());

        machine.broker.push([case("delivery")]);
        machine.accounting.push([company_reply()]);
        connect(&app, alias("acme"), None, true).await.unwrap();
        assert!(machine.console.opened.borrow().is_empty());
        let record = machine.record("acme").unwrap();
        assert!(record.connected && record.invitation_expires_at.is_none());
        assert!(app.invitation(&alias("acme")).unwrap().is_none());
        assert_eq!(machine.stored("acme").unwrap().realm_id, "123");
    }

    #[tokio::test]
    async fn a_dead_invitation_is_cleared_and_a_temporary_failure_is_not() {
        for (answer, cleared) in [
            ("expired", true),
            ("consumed", true),
            ("missing", true),
            ("failed", true),
            ("refresh-upstream-failure", false),
        ] {
            let machine = Machine::set_up();
            let app = machine.app();
            machine
                .broker
                .push([case("create-invitation"), case(answer)]);
            invite(&app, alias("acme"), SANDBOX).await.unwrap();
            assert!(connect(&app, alias("acme"), None, true).await.is_err());
            assert_eq!(machine.record("acme").is_none(), cleared, "{answer}");
        }
    }

    #[tokio::test]
    async fn a_connected_client_can_be_invited_to_reconnect() {
        let machine = Machine::set_up().with_company("acme", &connection("123"));
        let app = machine.app();
        machine
            .broker
            .push([case("create-invitation"), case("expired")]);
        invite(&app, alias("acme"), SANDBOX).await.unwrap();
        assert!(machine.record("acme").unwrap().connected);
        assert!(connect(&app, alias("acme"), None, true).await.is_err());
        // The dead invitation is gone and the connection is not.
        let record = machine.record("acme").unwrap();
        assert!(record.connected && record.invitation_expires_at.is_none());
        assert!(machine.stored("acme").is_some());
    }

    #[tokio::test]
    async fn a_mismatched_environment_or_company_id_is_never_stored() {
        for (field, value) in [("environment", "production"), ("realm_id", "../1")] {
            let machine = Machine::set_up();
            let mut delivery = case("delivery");
            let mut body: Value = serde_json::from_slice(&delivery.body).unwrap();
            body[field] = json!(value);
            delivery.body = serde_json::to_vec(&body).unwrap();
            machine.broker.push([case("create"), delivery]);
            assert!(connect_now(&machine, "acme").await.is_err());
            assert!(machine.stored("acme").is_none());
        }
    }
}
