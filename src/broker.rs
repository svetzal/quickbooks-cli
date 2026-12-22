//! Client for the Mojility Connect auth broker, contract v3. The broker holds
//! the Intuit app's keys; this machine proves itself with its operator key.
use std::{fmt, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use reqwest::{Method, StatusCode};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use url::Url;

use crate::{
    app::App,
    clock::Clock,
    company::Alias,
    config::QboEnvironment,
    http::{self, Reply, Transport},
};

pub const OPERATOR_KEY: &str = "operator-key";

/// Rounds of waiting that cover the ten minutes a `now` session lasts.
const POLL_ROUNDS: u32 = 300;
const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// An HTTPS address without credentials, query or fragment.
#[derive(Clone, Debug, PartialEq)]
pub struct BrokerUrl(Url);

impl std::str::FromStr for BrokerUrl {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        let url = Url::parse(value.trim_end_matches('/')).context("not a valid URL")?;
        ensure!(
            url.scheme() == "https"
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "the broker URL must use HTTPS, with no user name, query or fragment"
        );
        Ok(Self(url))
    }
}

impl fmt::Display for BrokerUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.as_str().trim_end_matches('/'))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Delivery {
    /// The operator approves in this browser and the CLI waits.
    Now,
    /// A client receives a link and the CLI collects the tokens later.
    Invitation,
}

#[derive(Deserialize)]
pub struct Session {
    pub session_id: String,
    pub poll_secret: String,
    pub authorization_url: String,
    pub expires_at: u64,
    pub invitation_url: Option<String>,
}

/// Tokens for the company that was approved. The broker sends them once.
#[derive(Deserialize)]
pub struct Delivered {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: u64,
    pub realm_id: String,
    pub environment: QboEnvironment,
}

#[derive(Deserialize)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: u64,
}

pub enum Poll {
    Pending,
    Delivered(Delivered),
}

#[derive(Debug)]
pub enum BrokerError {
    OperatorKeyRejected,
    EnvironmentUnavailable,
    ReconnectRequired,
    /// The session can never deliver tokens now.
    SessionEnded(&'static str),
    Other(anyhow::Error),
}

impl From<anyhow::Error> for BrokerError {
    fn from(error: anyhow::Error) -> Self {
        Self::Other(error)
    }
}

impl BrokerError {
    fn from_reply(reply: &Reply) -> Self {
        #[derive(Deserialize)]
        struct Body {
            error: String,
        }
        // Only known codes are used. The rest of the body is never repeated.
        let code = serde_json::from_slice::<Body>(&reply.body)
            .map(|body| body.error)
            .unwrap_or_default();
        match (reply.status.as_u16(), code.as_str()) {
            (403, "operator_key_rejected") => Self::OperatorKeyRejected,
            (503, "environment_unavailable") => Self::EnvironmentUnavailable,
            (401, "reconnect_required") => Self::ReconnectRequired,
            (400, "authorization_failed") => {
                Self::SessionEnded("Intuit did not complete the authorization")
            }
            (404, "session_not_found") => {
                Self::SessionEnded("the broker no longer has this session")
            }
            (409, "session_consumed") => Self::SessionEnded("its tokens were already collected"),
            (410, "session_expired") => Self::SessionEnded("it expired"),
            _ => Self::Other(anyhow::anyhow!(
                "the auth broker answered HTTP {}",
                reply.status
            )),
        }
    }

    /// The message for a person, ending with the exact next step.
    pub fn explain(self, alias: &Alias, environment: QboEnvironment) -> anyhow::Error {
        match self {
            Self::OperatorKeyRejected => anyhow::anyhow!(
                "the auth broker does not accept this machine's operator key. Run `qbo setup` to \
                 print its fingerprint, add that to OPERATOR_KEY_SHA256S in the broker's \
                 deploy.env, and deploy the broker"
            ),
            Self::EnvironmentUnavailable => anyhow::anyhow!(
                "the auth broker has no Intuit keys for {environment} yet. Store the app's \
                 {environment} client ID and secret in AWS Secrets Manager as \
                 infra/qbo-auth-broker/README.md describes, then run this command again"
            ),
            Self::ReconnectRequired => anyhow::anyhow!(
                "Intuit no longer accepts the authorization for {alias}. {}",
                reconnect(alias, environment)
            ),
            Self::SessionEnded(reason) => anyhow::anyhow!(
                "the authorization for {alias} cannot be completed: {reason}. {}",
                reconnect(alias, environment)
            ),
            Self::Other(error) => error,
        }
    }
}

pub fn reconnect(alias: &Alias, environment: QboEnvironment) -> String {
    format!(
        "Reconnect with `qbo company connect {alias} --environment {environment}`, or send the \
         client a link with `qbo company invite {alias} --environment {environment}`"
    )
}

pub struct Broker<'a> {
    transport: &'a dyn Transport,
    clock: &'a dyn Clock,
    url: BrokerUrl,
    operator_key: String,
}

impl App<'_> {
    pub fn broker(&self) -> Result<Broker<'_>> {
        const NOT_SET_UP: &str =
            "this machine is not set up yet. Run `qbo setup --broker-url URL` first";
        Ok(Broker {
            transport: self.broker_http,
            clock: self.clock,
            url: self
                .config
                .load()?
                .broker_url
                .context(NOT_SET_UP)?
                .parse()?,
            operator_key: self.secrets.get(OPERATOR_KEY)?.context(NOT_SET_UP)?,
        })
    }
}

impl Broker<'_> {
    pub async fn create(
        &self,
        environment: QboEnvironment,
        delivery: Delivery,
    ) -> Result<Session, BrokerError> {
        let session: Session = self
            .post(
                "sessions",
                &json!({
                    "environment": environment,
                    "delivery": match delivery {
                        Delivery::Now => "now",
                        Delivery::Invitation => "invitation",
                    },
                }),
            )
            .await?;
        self.check(&session, delivery)?;
        Ok(session)
    }

    /// The links are opened by a person who trusts them, so a wrong answer from
    /// the broker must not be able to choose where they lead.
    fn check(&self, session: &Session, delivery: Delivery) -> Result<()> {
        check_session_id(&session.session_id)?;
        let authorization =
            Url::parse(&session.authorization_url).context("invalid authorization URL")?;
        ensure!(
            authorization.scheme() == "https"
                && authorization.host_str() == Some("appcenter.intuit.com")
                && authorization.port().is_none()
                && authorization.username().is_empty()
                && authorization.password().is_none(),
            "the broker returned an authorization URL that is not Intuit's"
        );
        if delivery == Delivery::Invitation {
            let link = session
                .invitation_url
                .as_deref()
                .context("the broker returned no invitation link")?;
            let link = Url::parse(link).context("invalid invitation URL")?;
            ensure!(
                link.origin() == self.url.0.origin()
                    && link.username().is_empty()
                    && link.password().is_none()
                    && link.path() == format!("/invite/{}", session.session_id)
                    && link.query().is_none()
                    && link.fragment().is_none(),
                "the broker returned an invitation link that is not on {}",
                self.url
            );
        }
        Ok(())
    }

    /// Asks once. Tokens are delivered at most once, so a lost answer means
    /// starting again; asking twice would not bring them back.
    pub async fn poll(&self, session_id: &str, poll_secret: &str) -> Result<Poll, BrokerError> {
        let request = self.poll_request(session_id, poll_secret)?;
        poll_result(self.transport.send(request).await?)
    }

    pub async fn wait(&self, session: &Session) -> Result<Delivered, BrokerError> {
        let request = self.poll_request(&session.session_id, &session.poll_secret)?;
        for _ in 0..POLL_ROUNDS {
            let request = request.try_clone().context("invalid poll request")?;
            match poll_result(http::get(self.transport, self.clock, request).await?)? {
                Poll::Delivered(tokens) => return Ok(tokens),
                Poll::Pending => self.clock.sleep(POLL_INTERVAL).await,
            }
        }
        Err(BrokerError::SessionEnded("nobody approved it in time"))
    }

    pub async fn refresh(
        &self,
        environment: QboEnvironment,
        refresh_token: &str,
    ) -> Result<Tokens, BrokerError> {
        self.post(
            "tokens/refresh",
            &json!({"environment": environment, "refresh_token": refresh_token}),
        )
        .await
    }

    pub async fn revoke(
        &self,
        environment: QboEnvironment,
        refresh_token: &str,
    ) -> Result<(), BrokerError> {
        let body: Value = self
            .post(
                "tokens/revoke",
                &json!({"environment": environment, "refresh_token": refresh_token}),
            )
            .await?;
        if body["status"] != "revoked" {
            return Err(BrokerError::Other(anyhow::anyhow!(
                "the auth broker did not confirm the revocation"
            )));
        }
        Ok(())
    }

    /// Never repeated: a lost answer may hide a rotation or revocation that happened.
    async fn post<R: DeserializeOwned>(&self, path: &str, body: &Value) -> Result<R, BrokerError> {
        let mut request = http::request(Method::POST, &format!("{}/{path}", self.url))?;
        http::set_bearer(&mut request, &self.operator_key)?;
        http::set_json(&mut request, body)?;
        parse(&self.transport.send(request).await?)
    }

    fn poll_request(&self, session_id: &str, poll_secret: &str) -> Result<reqwest::Request> {
        check_session_id(session_id)?;
        let mut request =
            http::request(Method::GET, &format!("{}/sessions/{session_id}", self.url))?;
        http::set_bearer(&mut request, poll_secret)?;
        Ok(request)
    }
}

/// A session ID becomes part of a URL, so it may not contain anything else.
fn check_session_id(value: &str) -> Result<()> {
    if value.len() != 32 || !value.bytes().all(|c| c.is_ascii_hexdigit()) {
        bail!("the broker returned an invalid session ID");
    }
    Ok(())
}

fn poll_result(reply: Reply) -> Result<Poll, BrokerError> {
    if reply.status == StatusCode::ACCEPTED {
        return Ok(Poll::Pending);
    }
    parse(&reply).map(Poll::Delivered)
}

fn parse<R: DeserializeOwned>(reply: &Reply) -> Result<R, BrokerError> {
    if !reply.status.is_success() {
        return Err(BrokerError::from_reply(reply));
    }
    // The parse error is dropped because it can quote a token.
    serde_json::from_slice(&reply.body)
        .map_err(|_| BrokerError::Other(anyhow::anyhow!("the auth broker sent an invalid answer")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        clock::tests::FakeClock,
        company::tests::alias,
        http::tests::{Fake, body, reply},
    };

    const SANDBOX: QboEnvironment = QboEnvironment::Sandbox;

    fn contract() -> Value {
        serde_json::from_str(include_str!("../contracts/broker-v3.json")).unwrap()
    }

    fn case(name: &str) -> Value {
        contract()["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == name)
            .unwrap()
            .clone()
    }

    fn answer(case: &Value) -> Reply {
        reply(
            u16::try_from(case["response"]["status"].as_u64().unwrap()).unwrap(),
            &case["response"]["body"],
        )
    }

    fn broker<'a>(transport: &'a Fake, clock: &'a FakeClock, key: &str) -> Broker<'a> {
        Broker {
            transport,
            clock,
            url: "https://broker.invalid".parse().unwrap(),
            operator_key: key.into(),
        }
    }

    fn bearer(case: &Value) -> String {
        case["request"]["headers"]["authorization"]
            .as_str()
            .and_then(|value| value.strip_prefix("Bearer "))
            .unwrap_or_default()
            .to_owned()
    }

    /// Runs one contract case through the client and compares the request it sent.
    async fn run(case: &Value) -> Result<(), BrokerError> {
        let (transport, clock) = (Fake::new([answer(case)]), FakeClock::at(1_000));
        let request = &case["request"];
        let broker = broker(&transport, &clock, &bearer(case));
        let environment: Option<QboEnvironment> =
            serde_json::from_value(request["body"]["environment"].clone()).ok();
        let token = request["body"]["refresh_token"].as_str().unwrap_or("");
        let expected = &case["response"]["body"];
        let result = match case["operation"].as_str().unwrap() {
            "create" => {
                let delivery = if request["body"]["delivery"] == "invitation" {
                    Delivery::Invitation
                } else {
                    Delivery::Now
                };
                broker
                    .create(environment.unwrap(), delivery)
                    .await
                    .map(|session| {
                        assert_eq!(session.session_id, expected["session_id"]);
                        assert_eq!(session.poll_secret, expected["poll_secret"]);
                        assert_eq!(session.authorization_url, expected["authorization_url"]);
                        assert_eq!(session.expires_at, expected["expires_at"]);
                        assert_eq!(
                            session.invitation_url.as_deref(),
                            expected["invitation_url"].as_str()
                        );
                    })
            }
            "poll" => {
                let session_id = request["path"]
                    .as_str()
                    .unwrap()
                    .strip_prefix("/sessions/")
                    .unwrap();
                broker
                    .poll(session_id, &bearer(case))
                    .await
                    .map(|poll| match poll {
                        Poll::Pending => assert_eq!(expected["status"], "pending"),
                        Poll::Delivered(tokens) => {
                            assert_eq!(tokens.access_token, expected["access_token"]);
                            assert_eq!(tokens.refresh_token, expected["refresh_token"]);
                            assert_eq!(tokens.expires_in, expected["expires_in"]);
                            assert_eq!(tokens.realm_id, expected["realm_id"]);
                            assert_eq!(tokens.environment, SANDBOX);
                        }
                    })
            }
            "refresh" => broker
                .refresh(environment.unwrap(), token)
                .await
                .map(|tokens| {
                    assert_eq!(tokens.access_token, expected["access_token"]);
                    assert_eq!(tokens.refresh_token, expected["refresh_token"]);
                    assert_eq!(tokens.expires_in, expected["expires_in"]);
                }),
            "revoke" => broker.revoke(environment.unwrap(), token).await,
            // This client cannot build these requests; it must still reject the answer.
            _ => return parse::<Value>(&answer(case)).map(drop),
        };
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 1);
        let sent = &requests[0];
        assert_eq!(sent.method().as_str(), request["method"]);
        assert_eq!(sent.url().path(), request["path"]);
        assert_eq!(sent.url().query(), None);
        assert_eq!(
            sent.headers()["authorization"],
            request["headers"]["authorization"].as_str().unwrap()
        );
        if let Some(expected) = request.get("body") {
            assert_eq!(&body(sent), expected);
        }
        result
    }

    #[tokio::test]
    async fn consumer_verifies_the_shared_executable_contract() {
        let contract = contract();
        assert_eq!(contract["version"], "qbo-broker-v3");
        for case in contract["cases"].as_array().unwrap() {
            let status = case["response"]["status"].as_u64().unwrap();
            let result = run(case).await;
            assert_eq!(result.is_ok(), status < 400, "{}", case["name"]);
        }
    }

    #[tokio::test]
    async fn each_known_failure_names_its_own_next_step() {
        let acme = alias("acme");
        for (name, expected) in [
            ("create-unknown-operator", "OPERATOR_KEY_SHA256S"),
            ("refresh-unknown-operator", "`qbo setup`"),
            (
                "create-environment-not-configured",
                "no Intuit keys for sandbox",
            ),
            (
                "refresh-reauthorization-required",
                "`qbo company connect acme --environment sandbox`",
            ),
            ("expired", "`qbo company invite acme --environment sandbox`"),
            ("consumed", "already collected"),
            ("missing", "no longer has this session"),
            ("failed", "did not complete"),
            ("refresh-upstream-failure", "HTTP 502"),
        ] {
            let message = run(&case(name))
                .await
                .unwrap_err()
                .explain(&acme, SANDBOX)
                .to_string();
            assert!(message.contains(expected), "{name}: {message}");
            assert!(!message.contains("placeholder"), "{name}: {message}");
        }
    }

    #[tokio::test]
    async fn waiting_ends_with_the_tokens_or_after_a_fixed_number_of_rounds() {
        let session: Session =
            serde_json::from_value(case("create")["response"]["body"].clone()).unwrap();
        let (transport, clock) = (Fake::default(), FakeClock::at(1_000));
        transport.push(
            [case("pending"), case("exchanging"), case("delivery")]
                .iter()
                .map(answer),
        );
        let client = broker(&transport, &clock, "test-operator-placeholder");
        assert_eq!(client.wait(&session).await.ok().unwrap().realm_id, "123");
        assert_eq!(*clock.sleeps.borrow(), [POLL_INTERVAL; 2]);
        assert_eq!(
            transport.bearer(0),
            session.poll_secret,
            "polling uses the session's own secret, not the operator key"
        );

        let (transport, clock) = (Fake::default(), FakeClock::at(1_000));
        transport.push((0..POLL_ROUNDS).map(|_| answer(&case("pending"))));
        let client = broker(&transport, &clock, "test-operator-placeholder");
        assert!(client.wait(&session).await.is_err());
        assert_eq!(transport.requests.borrow().len(), POLL_ROUNDS as usize);
    }

    #[tokio::test]
    async fn links_that_lead_somewhere_else_are_refused() {
        for (field, value) in [
            (
                "authorization_url",
                "https://appcenter.intuit.com.evil.invalid/connect",
            ),
            (
                "authorization_url",
                "http://appcenter.intuit.com/connect/oauth2",
            ),
            (
                "invitation_url",
                "https://other.invalid/invite/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            ),
            (
                "invitation_url",
                "http://broker.invalid/invite/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            ),
            (
                "invitation_url",
                "https://broker.invalid:8443/invite/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            ),
            ("invitation_url", "https://broker.invalid/callback"),
            ("session_id", "../tokens/refresh"),
        ] {
            let mut case = case("create-invitation");
            case["response"]["body"][field] = json!(value);
            let (transport, clock) = (Fake::new([answer(&case)]), FakeClock::at(0));
            let client = broker(&transport, &clock, "test-operator-placeholder");
            let result = client.create(SANDBOX, Delivery::Invitation).await;
            assert!(result.is_err(), "{field} {value}");
        }
    }

    #[test]
    fn a_broker_address_must_be_plain_https() {
        assert_eq!(
            "https://broker.invalid/"
                .parse::<BrokerUrl>()
                .unwrap()
                .to_string(),
            "https://broker.invalid"
        );
        for value in [
            "http://broker.invalid",
            "https://user:secret@broker.invalid",
            "https://broker.invalid?token=x",
            "broker.invalid",
        ] {
            assert!(value.parse::<BrokerUrl>().is_err(), "{value}");
        }
    }
}
