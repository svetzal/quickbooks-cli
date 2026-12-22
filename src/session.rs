//! A company's access token, reused until shortly before it expires. Intuit
//! replaces the refresh token as it is used, so only one process at a time may
//! refresh, and the replacement must be stored before the lock is released.
use std::cell::RefCell;

use anyhow::{Context, Result, ensure};

use crate::{
    app::App,
    broker::{self, BrokerError},
    company::{Alias, Connection, select::Named},
    config::QboEnvironment,
    http::Pending,
    qbo::{
        api::{AccessToken, Endpoint, Reader, TokenSource},
        permit::{Target, describe},
    },
};

/// A token is not used in its last minutes, so it cannot expire on the way.
const MARGIN_SECONDS: u64 = 300;

/// One command's use of one company. The company cannot change part-way.
pub struct Session<'a> {
    app: &'a App<'a>,
    pub alias: Alias,
    pub named: Named,
    connection: RefCell<Connection>,
    environment: QboEnvironment,
    realm: String,
    grants: crate::qbo::permit::Grants,
}

impl<'a> Session<'a> {
    pub fn new(app: &'a App<'a>, alias: Alias, named: Named, connection: Connection) -> Self {
        Self {
            app,
            alias,
            named,
            environment: connection.environment,
            realm: connection.realm_id.clone(),
            grants: connection.grants.clone(),
            connection: RefCell::new(connection),
        }
    }

    /// Tells the operator whose books the command is about to use.
    pub fn announce(&self) {
        self.app.console.notice(&format!(
            "Company: {} ({}, {})",
            self.alias,
            self.environment,
            describe(&self.grants)
        ));
    }

    pub fn endpoint(&self) -> Endpoint<'_> {
        Endpoint {
            transport: self.app.accounting_http,
            clock: self.app.clock,
            tokens: self,
            environment: self.environment,
            realm: &self.realm,
        }
    }

    pub fn reader(&self) -> Reader<'_> {
        Reader::new(self.endpoint())
    }

    pub fn target(&self) -> Target<'_> {
        Target {
            alias: &self.alias,
            named: self.named,
            environment: self.environment,
            realm: &self.realm,
            grants: &self.grants,
        }
    }

    fn usable(&self, connection: &Connection, rejected: Option<&AccessToken>) -> bool {
        connection.access_expires_at > self.app.clock.now() + MARGIN_SECONDS
            && !rejected.is_some_and(|token| token.is(&connection.access_token))
    }

    async fn renew(&self, rejected: Option<&AccessToken>) -> Result<Connection> {
        let _held = self.app.lock_company(&self.alias)?;
        // Another command may have refreshed while this one waited for the lock.
        let mut connection = self
            .app
            .connection(&self.alias)?
            .with_context(|| format!("{} was removed while this command ran", self.alias))?;
        ensure!(
            connection.realm_id == self.realm && connection.environment == self.environment,
            "{} was connected to a different company while this command ran",
            self.alias
        );
        if self.usable(&connection, rejected) {
            return Ok(connection);
        }
        let requested_at = self.app.clock.now();
        let tokens = self
            .app
            .broker()?
            .refresh(connection.environment, &connection.refresh_token)
            .await
            .map_err(|error| match error {
                BrokerError::Other(error) => error.context(format!(
                    "could not refresh the access token for {}; run the command again",
                    self.alias
                )),
                known => known.explain(&self.alias, self.environment),
            })?;
        connection.access_token = tokens.access_token;
        connection.access_expires_at = requested_at + tokens.expires_in;
        connection.refresh_token = tokens.refresh_token;
        self.app
            .store_connection(&self.alias, &connection)
            .with_context(|| {
                format!(
                    "Intuit issued new tokens for {} but they could not be stored, so the stored \
                     ones may no longer work. Fix the secret store and try again. If Intuit then \
                     refuses, reconnecting is needed. {}",
                    self.alias,
                    broker::reconnect(&self.alias, self.environment)
                )
            })?;
        Ok(connection)
    }
}

impl TokenSource for Session<'_> {
    fn access_token<'a>(
        &'a self,
        rejected: Option<&'a AccessToken>,
    ) -> Pending<'a, Result<AccessToken>> {
        Box::pin(async move {
            let usable = self.usable(&self.connection.borrow(), rejected);
            if !usable {
                let renewed = self.renew(rejected).await?;
                self.connection.replace(renewed);
            }
            Ok(AccessToken::new(
                self.connection.borrow().access_token.clone(),
            ))
        })
    }

    fn reconnect(&self) -> String {
        broker::reconnect(&self.alias, self.environment)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::tests::Machine,
        company::tests::{alias, connection},
        http::tests::reply,
    };
    use serde_json::json;
    use std::rc::Rc;

    fn session<'a>(app: &'a App<'a>) -> Session<'a> {
        let connection = app.connection(&alias("acme")).unwrap().unwrap();
        Session::new(app, alias("acme"), Named::Flag, connection)
    }

    fn new_tokens() -> crate::http::Reply {
        reply(
            200,
            &json!({"access_token": "new-access-placeholder",
                "refresh_token": "new-refresh-placeholder", "expires_in": 3600}),
        )
    }

    #[tokio::test]
    async fn a_token_is_reused_until_five_minutes_before_it_expires() {
        let machine = Machine::set_up().with_company("acme", &connection("123"));
        let app = machine.app();
        let session = session(&app);
        machine.clock.time.set(10_000 - 301);
        for _ in 0..3 {
            let token = session.access_token(None).await.unwrap();
            assert!(token.is("stored-access-placeholder"));
        }
        assert!(machine.locks.taken.borrow().is_empty());

        machine.clock.time.set(10_000 - 300);
        machine.broker.push([new_tokens()]);
        for _ in 0..3 {
            let token = session.access_token(None).await.unwrap();
            assert!(token.is("new-access-placeholder"));
        }
        assert_eq!(machine.broker.sent().len(), 1);
        assert_eq!(
            machine.broker.body(0),
            json!({"environment": "sandbox", "refresh_token": "stored-refresh-placeholder"})
        );
        let stored = machine.stored("acme").unwrap();
        assert_eq!(stored.refresh_token, "new-refresh-placeholder");
        assert_eq!(stored.access_expires_at, 9_700 + 3_600);
        assert!(!machine.locks.is_held("company-acme"));
    }

    #[tokio::test]
    async fn a_command_that_waited_uses_the_tokens_another_command_stored() {
        let machine = Rc::new(Machine::set_up().with_company("acme", &connection("123")));
        machine.clock.time.set(9_900);
        let other = machine.clone();
        *machine.locks.before.borrow_mut() = Some(Box::new(move |_| {
            let mut refreshed = connection("123");
            refreshed.access_token = "their-access-placeholder".into();
            refreshed.access_expires_at = 20_000;
            other
                .app()
                .store_connection(&alias("acme"), &refreshed)
                .unwrap();
        }));
        let app = machine.app();
        let token = session(&app).access_token(None).await.unwrap();
        assert!(token.is("their-access-placeholder"));
        assert!(
            machine.broker.sent().is_empty(),
            "the refresh token must not be used twice"
        );
    }

    #[tokio::test]
    async fn a_token_that_quickbooks_refused_is_replaced_before_it_expires() {
        let machine = Machine::set_up().with_company("acme", &connection("123"));
        let app = machine.app();
        let session = session(&app);
        let refused = session.access_token(None).await.unwrap();
        machine.broker.push([new_tokens()]);
        let token = session.access_token(Some(&refused)).await.unwrap();
        assert!(token.is("new-access-placeholder"));
    }

    #[tokio::test]
    async fn failing_to_store_rotated_tokens_says_that_reconnecting_may_be_needed() {
        let machine = Machine::set_up().with_company("acme", &connection("123"));
        machine.clock.time.set(9_900);
        machine.broker.push([new_tokens()]);
        machine.secrets.refuse_writes.set(true);
        let app = machine.app();
        let error = session(&app).access_token(None).await.err().unwrap();
        let message = format!("{error:#}");
        assert!(message.contains("reconnecting is needed"), "{message}");
        assert!(message.contains("qbo company connect acme"), "{message}");
        assert!(!message.contains("placeholder"), "{message}");
        assert!(!machine.locks.is_held("company-acme"));
    }

    #[tokio::test]
    async fn a_lost_authorization_names_the_company_and_the_next_command() {
        let machine = Machine::set_up().with_company("acme", &connection("123"));
        machine.clock.time.set(9_900);
        machine
            .broker
            .push([reply(401, &json!({"error": "reconnect_required"}))]);
        let app = machine.app();
        let error = session(&app).access_token(None).await.err().unwrap();
        assert!(
            error
                .to_string()
                .contains("`qbo company connect acme --environment sandbox`"),
            "{error}"
        );
        let kept = machine.stored("acme").unwrap();
        assert_eq!(kept.refresh_token, "stored-refresh-placeholder");
    }

    #[tokio::test]
    async fn a_company_that_changed_underneath_stops_the_command() {
        for replacement in [None, Some(connection("456"))] {
            let machine = Machine::set_up().with_company("acme", &connection("123"));
            let app = machine.app();
            let session = session(&app);
            machine.clock.time.set(9_900);
            match &replacement {
                Some(other) => app.store_connection(&alias("acme"), other).unwrap(),
                None => app.forget_company(&alias("acme")).unwrap(),
            }
            assert!(session.access_token(None).await.is_err());
            assert!(machine.broker.sent().is_empty());
        }
    }
}
