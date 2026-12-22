use std::time::Duration;

use anyhow::{Context, Result, bail};
use reqwest::StatusCode;
use serde::Deserialize;
use url::Url;

use crate::{
    cli::LoginArgs,
    config::QboConfig,
    http::{self, Sleeper, Transport},
    secrets,
};

#[derive(Deserialize)]
pub struct TokenResponse {
    pub access_token: String,
    pub refresh_token: String,
}

pub async fn login(args: LoginArgs) -> Result<()> {
    let broker_url = normalize_broker_url(&args.broker_url)?;
    let session = create_broker_session(&broker_url).await?;

    let authorization =
        Url::parse(&session.authorization_url).context("invalid authorization URL")?;
    if authorization.scheme() != "https"
        || authorization.host_str() != Some("appcenter.intuit.com")
        || !authorization.username().is_empty()
        || authorization.password().is_some()
    {
        bail!("unexpected authorization URL from broker");
    }
    println!(
        "Open this URL to authorize QBO access:\n{}\n",
        session.authorization_url
    );

    if !args.no_open_browser {
        open::that(session.authorization_url.as_str()).context("failed to open browser")?;
    }

    println!("Waiting for brokered OAuth callback...");
    let login = poll_broker_session(&broker_url, &session).await?;

    secrets::set_access_token(&login.access_token)?;
    secrets::set_refresh_token(&login.refresh_token)?;

    let config = QboConfig {
        environment: login.environment.unwrap_or(args.environment),
        client_id: login.client_id,
        realm_id: Some(login.realm_id),
        broker_url: Some(broker_url),
    };
    config.save()?;

    println!(
        "Connected to QBO realm through auth broker. Access token expires in {} seconds.",
        login.expires_in
    );
    Ok(())
}

pub async fn refresh_access_token(config: &QboConfig) -> Result<TokenResponse> {
    let broker_url = config
        .broker_url
        .as_deref()
        .context("missing broker URL; run `qbo auth login --broker-url ...` again")?;
    let refresh_token = secrets::get_refresh_token()
        .context("missing refresh token; run `qbo auth login` first")?;
    let transport = http::client()?;
    broker_token(&transport, broker_url, "refresh", &refresh_token).await
}

#[derive(Deserialize)]
struct BrokerSession {
    session_id: String,
    poll_secret: String,
    authorization_url: String,
}

#[derive(Deserialize)]
struct BrokerLoginComplete {
    access_token: String,
    refresh_token: String,
    expires_in: u64,
    realm_id: String,
    client_id: Option<String>,
    environment: Option<crate::config::QboEnvironment>,
}

async fn broker_token<T: Transport, R: for<'de> Deserialize<'de>>(
    transport: &T,
    broker_url: &str,
    operation: &str,
    refresh_token: &str,
) -> Result<R> {
    let request = http::client()?
        .post(format!(
            "{}/tokens/{operation}",
            normalize_broker_url(broker_url)?
        ))
        .json(&serde_json::json!({"refresh_token": refresh_token}))
        .build()?;
    http::parse(transport.send(request).await?)
}

async fn create_broker_session(broker_url: &str) -> Result<BrokerSession> {
    create_session(&http::client()?, broker_url).await
}

async fn create_session<T: Transport>(transport: &T, broker_url: &str) -> Result<BrokerSession> {
    let request = http::client()?
        .post(format!("{}/sessions", normalize_broker_url(broker_url)?))
        .build()?;
    http::parse(transport.send(request).await?)
}

async fn poll_broker_session(
    broker_url: &str,
    session: &BrokerSession,
) -> Result<BrokerLoginComplete> {
    poll_session(&http::client()?, &http::TokioSleeper, broker_url, session).await
}

async fn poll_session<T: Transport, S: Sleeper>(
    transport: &T,
    sleeper: &S,
    broker_url: &str,
    session: &BrokerSession,
) -> Result<BrokerLoginComplete> {
    // Never allow a broker response to turn a session ID into a URL path or query.
    if session.session_id.len() != 32 || !session.session_id.bytes().all(|c| c.is_ascii_hexdigit())
    {
        bail!("invalid broker session ID");
    }
    let request = http::client()?
        .get(format!(
            "{}/sessions/{}",
            normalize_broker_url(broker_url)?,
            session.session_id
        ))
        .bearer_auth(&session.poll_secret)
        .build()?;
    for _ in 0..150 {
        // Delivery is at most once. Transport errors are never retried automatically.
        let reply = http::get(
            transport,
            sleeper,
            request.try_clone().context("invalid poll request")?,
        )
        .await?;
        if reply.status == StatusCode::ACCEPTED {
            sleeper.sleep(Duration::from_secs(2)).await;
        } else {
            return http::parse(reply);
        }
    }
    bail!("authorization session expired; reconnect with `qbo auth login`")
}

#[derive(Deserialize)]
struct Revoked {
    status: String,
}

const REVOCATION_RETAINED: &str = "Revocation failed or was not confirmed; local credentials retained. \
Retry `qbo auth disconnect`, or disconnect in QuickBooks Connected Apps and then run `qbo auth logout`";

/// Revoke remotely, then clear local state. Local credentials are kept unless
/// revocation is confirmed, so the operator can always retry. Never retried
/// automatically: a lost response may hide a revocation that already happened.
async fn revoke_then_clear<T: Transport>(
    transport: &T,
    broker_url: &str,
    token: &str,
    clear: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let confirmed = broker_token::<_, Revoked>(transport, broker_url, "revoke", token)
        .await
        .is_ok_and(|revoked| revoked.status == "revoked");
    if !confirmed {
        bail!(REVOCATION_RETAINED);
    }
    clear().context("Intuit authorization revoked, but local cleanup failed; run `qbo auth logout`")
}

pub async fn disconnect() -> Result<()> {
    let config = QboConfig::load()?;
    let token = secrets::get_refresh_token()
        .context("missing refresh token; disconnect in QuickBooks Connected Apps")?;
    let broker_url = config.broker_url.as_deref().context("missing broker URL")?;
    revoke_then_clear(&http::client()?, broker_url, &token, || {
        secrets::delete_all()?;
        QboConfig::remove()
    })
    .await?;
    println!("Disconnected from QuickBooks and removed local credentials.");
    Ok(())
}

fn normalize_broker_url(value: &str) -> Result<String> {
    let url = Url::parse(value).context("broker URL must be a valid URL")?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        bail!("broker URL must use HTTPS");
    }

    Ok(value.trim_end_matches('/').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{
        Reply,
        tests::{Clock, Fake},
    };
    use std::cell::{Cell, RefCell};

    fn contracts() -> serde_json::Value {
        serde_json::from_str(include_str!("../contracts/broker-v2.json")).unwrap()
    }
    fn reply(case: &serde_json::Value) -> Reply {
        Reply {
            status: StatusCode::from_u16(case["response"]["status"].as_u64().unwrap() as u16)
                .unwrap(),
            body: serde_json::to_vec(&case["response"]["body"]).unwrap(),
        }
    }
    fn fake(case: &serde_json::Value) -> Fake {
        Fake {
            requests: RefCell::default(),
            replies: RefCell::new([reply(case)].into()),
        }
    }

    #[tokio::test]
    async fn consumer_verifies_shared_executable_contracts() {
        let contract = contracts();
        assert_eq!(contract["version"], "qbo-broker-v2");
        let cases = contract["cases"].as_array().unwrap();
        let delivery = cases.iter().find(|c| c["name"] == "delivery").unwrap();
        for case in cases {
            let transport = fake(case);
            let operation = case["operation"].as_str().unwrap();
            let expected = case["response"]["status"].as_u64().unwrap();
            let result = match operation {
                "create" => create_session(&transport, "https://broker.invalid")
                    .await
                    .map(|v| {
                        assert_eq!(v.session_id, case["response"]["body"]["session_id"]);
                        assert_eq!(v.poll_secret, case["response"]["body"]["poll_secret"]);
                        assert_eq!(
                            v.authorization_url,
                            case["response"]["body"]["authorization_url"]
                        );
                    }),
                "poll" => {
                    if expected == 202 {
                        transport.replies.borrow_mut().push_back(reply(delivery));
                    }
                    let header = case["request"]["headers"]["authorization"]
                        .as_str()
                        .unwrap();
                    let session = BrokerSession {
                        session_id: "a".repeat(32),
                        poll_secret: header.strip_prefix("Bearer ").unwrap().into(),
                        authorization_url: String::new(),
                    };
                    poll_session(
                        &transport,
                        &Clock::default(),
                        "https://broker.invalid",
                        &session,
                    )
                    .await
                    .map(|v| {
                        assert_eq!(v.access_token, "test-access-placeholder");
                        assert_eq!(v.refresh_token, "test-refresh-placeholder");
                        assert_eq!(v.expires_in, 3600);
                        assert_eq!(v.realm_id, "123");
                    })
                }
                "refresh" => broker_token::<_, TokenResponse>(
                    &transport,
                    "https://broker.invalid",
                    "refresh",
                    "test-refresh-placeholder",
                )
                .await
                .map(|v| {
                    assert_eq!(v.access_token, "test-access-placeholder");
                    assert_eq!(v.refresh_token, "test-refresh-placeholder");
                }),
                "revoke" => {
                    let cleared = Cell::new(false);
                    let result = revoke_then_clear(
                        &transport,
                        "https://broker.invalid",
                        "test-refresh-placeholder",
                        || {
                            cleared.set(true);
                            Ok(())
                        },
                    )
                    .await;
                    assert_eq!(
                        cleared.get(),
                        expected == 200,
                        "credentials retained on failed revocation"
                    );
                    result
                }
                _ => {
                    // Legacy v1 and malformed requests are explicitly rejected by v2.
                    let spec = &case["request"];
                    let mut request = http::client().unwrap().request(
                        spec["method"].as_str().unwrap().parse().unwrap(),
                        format!("https://broker.invalid{}", spec["path"].as_str().unwrap()),
                    );
                    if let Some(query) = spec.get("query") {
                        request = request.query(query);
                    }
                    if let Some(body) = spec.get("body") {
                        request = request.json(body);
                    }
                    http::parse::<serde_json::Value>(
                        transport.send(request.build().unwrap()).await.unwrap(),
                    )
                    .map(|_| ())
                }
            };
            assert_eq!(result.is_ok(), expected < 400, "{}", case["name"]);
            if let Err(error) = &result {
                let message = error.to_string();
                if operation == "refresh" && expected == 401 {
                    assert!(message.contains("qbo auth login"), "{message}");
                }
                if operation == "revoke" {
                    assert!(message.contains("credentials retained"), "{message}");
                }
            }
            let requests = transport.requests.borrow();
            let request = &requests[0];
            assert_eq!(request.method().as_str(), case["request"]["method"]);
            assert_eq!(request.url().path(), case["request"]["path"]);
            if operation == "poll" {
                assert_eq!(request.url().query(), None);
                assert_eq!(
                    request.headers()["authorization"].to_str().unwrap(),
                    case["request"]["headers"]["authorization"]
                );
            }
            if let Some(body) = case["request"].get("body") {
                let actual: serde_json::Value =
                    serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
                assert_eq!(&actual, body);
            }
            assert!(transport.replies.borrow().is_empty());
        }
    }

    #[tokio::test]
    async fn local_cleanup_failure_after_revocation_points_to_logout() {
        let transport = Fake {
            requests: RefCell::default(),
            replies: RefCell::new(
                [Reply {
                    status: StatusCode::OK,
                    body: br#"{"status":"revoked"}"#.to_vec(),
                }]
                .into(),
            ),
        };
        let error = revoke_then_clear(
            &transport,
            "https://broker.invalid",
            "test-refresh-placeholder",
            || bail!("secret store locked"),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("qbo auth logout"));
    }

    #[tokio::test]
    async fn optional_v1_response_fields_may_be_absent_and_new_fields_ignored() {
        let mut case = contracts()["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "delivery")
            .unwrap()
            .clone();
        let body = case["response"]["body"].as_object_mut().unwrap();
        for field in ["client_id", "environment"] {
            body.remove(field);
        }
        body.insert("future_field".into(), serde_json::json!(true));
        let session = BrokerSession {
            session_id: "a".repeat(32),
            poll_secret: "test-poll-placeholder".into(),
            authorization_url: String::new(),
        };
        let result = poll_session(
            &fake(&case),
            &Clock::default(),
            "https://broker.invalid",
            &session,
        )
        .await
        .unwrap();
        assert!(result.client_id.is_none());
        assert!(result.environment.is_none());
    }

    #[tokio::test]
    async fn pending_polling_has_a_fixed_bound_without_real_time() {
        let pending = contracts()["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "pending")
            .unwrap()
            .clone();
        let transport = fake(&pending);
        for _ in 1..150 {
            transport.replies.borrow_mut().push_back(reply(&pending));
        }
        let clock = Clock::default();
        let session = BrokerSession {
            session_id: "a".repeat(32),
            poll_secret: "test-poll-placeholder".into(),
            authorization_url: String::new(),
        };
        assert!(
            poll_session(&transport, &clock, "https://broker.invalid", &session)
                .await
                .is_err()
        );
        assert_eq!(transport.requests.borrow().len(), 150);
        assert_eq!(clock.0.borrow().len(), 150);
    }

    #[test]
    fn broker_url_must_be_plain_https() {
        for value in [
            "http://broker.invalid",
            "https://user:secret@broker.invalid",
            "https://broker.invalid?token=x",
        ] {
            assert!(normalize_broker_url(value).is_err());
        }
    }
}
