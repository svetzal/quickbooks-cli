//! The HTTP boundary: one trait, bounded bodies and timeouts, and a retry
//! policy that applies to GET requests only.
use std::{future::Future, pin::Pin, time::Duration};

use anyhow::{Context, Result, bail};
use reqwest::{
    Method, Request, StatusCode,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue},
};

use crate::clock::Clock;

pub type Pending<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

pub struct Reply {
    pub status: StatusCode,
    pub body: Vec<u8>,
    /// Intuit's request identifier, which their support asks for.
    pub intuit_tid: Option<String>,
}

pub trait Transport {
    fn send(&self, request: Request) -> Pending<'_, Result<Reply>>;
}

/// The real transport. Limits differ by purpose: token exchanges are tiny, and
/// a page of 1000 accounting records or a ledger report is not.
pub struct Http {
    client: reqwest::Client,
    max_body: usize,
}

impl Http {
    pub fn for_broker() -> Result<Self> {
        Self::new(Duration::from_secs(15), 1024 * 1024)
    }

    pub fn for_accounting() -> Result<Self> {
        Self::new(Duration::from_secs(120), 64 * 1024 * 1024)
    }

    fn new(timeout: Duration, max_body: usize) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .connect_timeout(Duration::from_secs(5))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("failed to initialize HTTP client")?;
        Ok(Self { client, max_body })
    }
}

impl Transport for Http {
    fn send(&self, request: Request) -> Pending<'_, Result<Reply>> {
        Box::pin(async move {
            let host = request.url().host_str().unwrap_or_default().to_owned();
            // Never attach the transport error: it can quote the request URL.
            let mut response = self.client.execute(request).await.map_err(|error| {
                let reason = if error.is_timeout() {
                    "it did not answer in time"
                } else if error.is_connect() {
                    "the connection failed"
                } else {
                    "the request failed"
                };
                anyhow::anyhow!("no answer from {host}: {reason}")
            })?;
            let status = response.status();
            let intuit_tid = response
                .headers()
                .get("intuit_tid")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            let mut body = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|_| anyhow::anyhow!("the answer from {host} was interrupted"))?
            {
                if body.len() + chunk.len() > self.max_body {
                    bail!(
                        "the answer from {host} is larger than {} MiB",
                        self.max_body / (1024 * 1024)
                    );
                }
                body.extend_from_slice(&chunk);
            }
            Ok(Reply {
                status,
                body,
                intuit_tid,
            })
        })
    }
}

pub fn request(method: Method, url: &str) -> Result<Request> {
    let mut request = Request::new(method, url.parse().context("invalid request URL")?);
    request
        .headers_mut()
        .insert(ACCEPT, HeaderValue::from_static("application/json"));
    Ok(request)
}

pub fn set_bearer(request: &mut Request, token: &str) -> Result<()> {
    let mut value = HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| anyhow::anyhow!("a stored credential has invalid characters"))?;
    value.set_sensitive(true);
    request.headers_mut().insert(AUTHORIZATION, value);
    Ok(())
}

pub fn set_json(request: &mut Request, body: &serde_json::Value) -> Result<()> {
    request
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    *request.body_mut() = Some(serde_json::to_vec(body)?.into());
    Ok(())
}

fn retry_delay(status: StatusCode, attempt: u32) -> Option<Duration> {
    if attempt < 3 && matches!(status.as_u16(), 429 | 500 | 502 | 503 | 504) {
        Some(Duration::from_secs(1 << attempt))
    } else {
        None
    }
}

/// Sends a GET, repeating it a bounded number of times on transient statuses.
/// Any other method is refused, because a repeated write is not safe.
pub async fn get(transport: &dyn Transport, clock: &dyn Clock, request: Request) -> Result<Reply> {
    if request.method() != Method::GET {
        bail!("only GET requests may be repeated");
    }
    for attempt in 0..=3 {
        let reply = transport
            .send(request.try_clone().context("GET must be repeatable")?)
            .await?;
        match retry_delay(reply.status, attempt) {
            Some(delay) => clock.sleep(delay).await,
            None => return Ok(reply),
        }
    }
    unreachable!("retry_delay returns None on the final attempt")
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::clock::tests::FakeClock;
    use serde_json::Value;
    use std::{cell::RefCell, collections::VecDeque};

    pub fn reply(status: u16, body: &Value) -> Reply {
        Reply {
            status: StatusCode::from_u16(status).unwrap(),
            body: serde_json::to_vec(body).unwrap(),
            intuit_tid: None,
        }
    }

    /// Answers requests in order and records them. An unplanned request fails the test.
    #[derive(Default)]
    pub struct Fake {
        pub replies: RefCell<VecDeque<Result<Reply>>>,
        pub requests: RefCell<Vec<Request>>,
    }

    impl Fake {
        pub fn new(replies: impl IntoIterator<Item = Reply>) -> Self {
            let fake = Self::default();
            fake.push(replies);
            fake
        }

        pub fn push(&self, replies: impl IntoIterator<Item = Reply>) {
            self.replies
                .borrow_mut()
                .extend(replies.into_iter().map(Ok));
        }

        pub fn sent(&self) -> Vec<(String, String)> {
            self.requests
                .borrow()
                .iter()
                .map(|r| (r.method().to_string(), r.url().path().to_owned()))
                .collect()
        }

        pub fn body(&self, index: usize) -> Value {
            body(&self.requests.borrow()[index])
        }

        pub fn bearer(&self, index: usize) -> String {
            self.requests.borrow()[index].headers()["authorization"]
                .to_str()
                .unwrap()
                .strip_prefix("Bearer ")
                .unwrap()
                .to_owned()
        }
    }

    pub fn body(request: &Request) -> Value {
        serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap()
    }

    impl Transport for Fake {
        fn send(&self, request: Request) -> Pending<'_, Result<Reply>> {
            let description = format!("{} {}", request.method(), request.url().path());
            self.requests.borrow_mut().push(request);
            let reply = self
                .replies
                .borrow_mut()
                .pop_front()
                .unwrap_or_else(|| panic!("unexpected request: {description}"));
            Box::pin(async move { reply })
        }
    }

    #[tokio::test]
    async fn retries_only_transient_responses_with_a_bound() {
        let fake = Fake::new([429, 502, 503, 504].map(|code| reply(code, &Value::Null)));
        let clock = FakeClock::at(0);
        let request = request(Method::GET, "https://example.invalid/query").unwrap();
        let last = get(&fake, &clock, request).await.unwrap();
        assert_eq!(last.status, 504);
        assert_eq!(*clock.sleeps.borrow(), [1, 2, 4].map(Duration::from_secs));
        assert_eq!(fake.requests.borrow().len(), 4);
        assert!(retry_delay(StatusCode::UNAUTHORIZED, 0).is_none());
    }

    #[tokio::test]
    async fn a_write_can_never_enter_the_retry_path() {
        let fake = Fake::default();
        let request = request(Method::POST, "https://example.invalid/invoice").unwrap();
        assert!(get(&fake, &FakeClock::at(0), request).await.is_err());
        assert!(fake.requests.borrow().is_empty());
    }

    #[test]
    fn a_bearer_credential_is_hidden_from_debug_output() {
        let mut request = request(Method::GET, "https://example.invalid/").unwrap();
        set_bearer(&mut request, "test-access-placeholder").unwrap();
        assert!(!format!("{request:?}").contains("placeholder"));
    }
}
