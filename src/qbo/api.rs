//! The QuickBooks accounting API. [`Reader`] has no way to send anything but GET,
//! and returns what it reads as [`Contents`], which decides who may see it.
//! [`Writer`] sends the one POST that a [`WritePermit`] describes, and a permit
//! exists only after every local check on that write has passed.
use std::fmt;

use anyhow::{Context, Result, ensure};
use reqwest::{
    Method, Request,
    header::{CONTENT_TYPE, HeaderValue},
};
use serde_json::{Map, Value};

use super::{
    contents::{self, Contents},
    permit::WritePermit,
};
use crate::{
    clock::Clock,
    config::QboEnvironment,
    http::{self, Pending, Reply, Transport},
};

pub const MINOR_VERSION: &str = "75";

#[derive(Clone, PartialEq)]
pub struct AccessToken(String);

impl AccessToken {
    pub fn new(value: String) -> Self {
        Self(value)
    }

    /// Compares without giving the caller the value.
    pub fn is(&self, value: &str) -> bool {
        self.0 == value
    }
}

pub trait TokenSource {
    /// A usable token. `rejected` is one that QuickBooks just refused, so the
    /// same one must not come back.
    fn access_token<'a>(
        &'a self,
        rejected: Option<&'a AccessToken>,
    ) -> Pending<'a, Result<AccessToken>>;

    /// What to do when QuickBooks refuses a token that should be good.
    fn reconnect(&self) -> String;
}

/// What a request needs, apart from what it asks.
#[derive(Clone, Copy)]
pub struct Endpoint<'a> {
    pub transport: &'a dyn Transport,
    pub clock: &'a dyn Clock,
    pub tokens: &'a dyn TokenSource,
    pub environment: QboEnvironment,
    pub realm: &'a str,
}

impl Endpoint<'_> {
    fn request(
        &self,
        method: Method,
        path: &str,
        parameters: &[(&str, &str)],
        token: &AccessToken,
    ) -> Result<Request> {
        ensure!(
            !self.realm.is_empty() && self.realm.bytes().all(|b| b.is_ascii_digit()),
            "the stored company ID is not valid"
        );
        let mut request = http::request(
            method,
            &format!(
                "{}/v3/company/{}/{path}",
                self.environment.api_base_url(),
                self.realm
            ),
        )?;
        request
            .url_mut()
            .query_pairs_mut()
            .extend_pairs(parameters)
            .append_pair("minorversion", MINOR_VERSION);
        http::set_bearer(&mut request, &token.0)?;
        Ok(request)
    }
}

#[derive(Clone, Copy)]
pub struct Reader<'a>(Endpoint<'a>);

impl<'a> Reader<'a> {
    pub fn new(endpoint: Endpoint<'a>) -> Self {
        Self(endpoint)
    }

    pub fn environment(&self) -> QboEnvironment {
        self.0.environment
    }

    pub fn realm(&self) -> &'a str {
        self.0.realm
    }

    pub async fn get(&self, path: &str, parameters: &[(&str, &str)]) -> Result<Contents<Value>> {
        let mut token = self.0.tokens.access_token(None).await?;
        let mut reply = self.attempt(path, parameters, &token).await?;
        if reply.status == 401 {
            // The token can be refused before its time, for instance after a
            // reconnection elsewhere. A fresh one settles whether access is gone.
            token = self.0.tokens.access_token(Some(&token)).await?;
            reply = self.attempt(path, parameters, &token).await?;
        }
        let next = matches!(reply.status.as_u16(), 401 | 403).then(|| {
            format!(
                "The client may have disconnected Mojility Connect in QuickBooks. {}",
                self.0.tokens.reconnect()
            )
        });
        let body: Option<Value> = serde_json::from_slice(&reply.body).ok();
        if !reply.status.is_success() || body.as_ref().is_some_and(|b| fault(b).is_some()) {
            return Err(QuickBooksError::new(&reply, body.as_ref(), &token, next).into());
        }
        let body = body.context("QuickBooks sent an answer that is not JSON")?;
        Ok(Contents::new(self.environment(), body))
    }

    /// Runs one SELECT and returns the `QueryResponse` object.
    pub async fn query(&self, statement: &str) -> Result<Contents<Map<String, Value>>> {
        self.get("query", &[("query", statement)])
            .await?
            .try_map(|answer| {
                contents::object(answer, "QueryResponse")
                    .ok_or("QuickBooks sent a query answer without results")
            })
    }

    async fn attempt(
        &self,
        path: &str,
        parameters: &[(&str, &str)],
        token: &AccessToken,
    ) -> Result<Reply> {
        let request = self.0.request(Method::GET, path, parameters, token)?;
        http::get(self.0.transport, self.0.clock, request).await
    }
}

/// Holds a permit, so it exists only for a write that passed every check.
pub struct Writer<'a> {
    endpoint: Endpoint<'a>,
    permit: &'a WritePermit<'a>,
}

impl<'a> Writer<'a> {
    /// Refuses an endpoint for any company other than the permitted one.
    pub fn new(endpoint: Endpoint<'a>, permit: &'a WritePermit<'a>) -> Result<Self> {
        permit.check_endpoint(endpoint.environment, endpoint.realm)?;
        Ok(Self { endpoint, permit })
    }

    pub fn permit(&self) -> &'a WritePermit<'a> {
        self.permit
    }

    pub fn reader(&self) -> Reader<'a> {
        Reader(self.endpoint)
    }

    /// Builds the permitted request. Nothing is sent until [`PreparedWrite::send`].
    pub async fn prepare(&self, request_id: &str) -> Result<PreparedWrite<'a>> {
        let write = self.permit.write()?;
        let token = self.endpoint.tokens.access_token(None).await?;
        let mut parameters = vec![("requestid", request_id)];
        if let Some(recipient) = write.send_to {
            parameters.push(("sendTo", recipient));
        }
        let mut request = self
            .endpoint
            .request(Method::POST, &write.path, &parameters, &token)?;
        match write.body {
            Some(body) => http::set_json(&mut request, body)?,
            None => {
                request.headers_mut().insert(
                    CONTENT_TYPE,
                    HeaderValue::from_static("application/octet-stream"),
                );
                *request.body_mut() = Some(Vec::new().into());
            }
        }
        Ok(PreparedWrite {
            transport: self.endpoint.transport,
            request,
            token,
        })
    }
}

/// One POST, sent once: `send` consumes it and never repeats it.
pub struct PreparedWrite<'a> {
    transport: &'a dyn Transport,
    request: Request,
    token: AccessToken,
}

impl PreparedWrite<'_> {
    /// The answer is a plain value, because a permit exists for a sandbox company only.
    pub async fn send(self) -> Result<Value> {
        let reply = self.transport.send(self.request).await?;
        let body: Option<Value> = serde_json::from_slice(&reply.body).ok();
        if !reply.status.is_success() || body.as_ref().is_some_and(|b| fault(b).is_some()) {
            return Err(QuickBooksError::new(&reply, body.as_ref(), &self.token, None).into());
        }
        body.context("QuickBooks sent an answer that is not JSON")
    }
}

/// A refusal from QuickBooks, reduced to what is safe and useful to print.
#[derive(Debug)]
pub struct QuickBooksError {
    pub status: u16,
    faults: Vec<String>,
    intuit_tid: Option<String>,
    next: Option<String>,
}

impl QuickBooksError {
    fn new(reply: &Reply, body: Option<&Value>, token: &AccessToken, next: Option<String>) -> Self {
        let faults = body
            .and_then(fault)
            .and_then(|fault| field(fault, "Error")?.as_array())
            .into_iter()
            .flatten()
            .map(|error| describe(error, token))
            .collect();
        Self {
            status: reply.status.as_u16(),
            faults,
            intuit_tid: reply.intuit_tid.clone(),
            next,
        }
    }
}

impl fmt::Display for QuickBooksError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "QuickBooks refused the request (HTTP {})", self.status)?;
        if !self.faults.is_empty() {
            write!(f, ": {}", self.faults.join("; "))?;
        }
        if let Some(tid) = &self.intuit_tid {
            write!(f, " [intuit_tid {}]", printable(tid))?;
        }
        if let Some(next) = &self.next {
            write!(f, ". {next}")?;
        }
        Ok(())
    }
}

impl std::error::Error for QuickBooksError {}

/// A fault sits at the top level, or inside the query result, even with HTTP 200.
fn fault(body: &Value) -> Option<&Value> {
    field(body, "Fault").or_else(|| field(body.get("QueryResponse")?, "Fault"))
}

/// Authentication faults arrive with lower-case names, all others capitalized.
fn field<'v>(value: &'v Value, name: &str) -> Option<&'v Value> {
    value
        .get(name)
        .or_else(|| value.get(name.to_ascii_lowercase()))
}

fn describe(error: &Value, token: &AccessToken) -> String {
    let text = |name| {
        let text = match field(error, name)? {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            // Nothing that QuickBooks documents, so it could hold anything.
            _ => return None,
        };
        Some(printable(&text.replace(&token.0, "[token removed]")))
    };
    let code = text("code").unwrap_or_else(|| "no code".into());
    let message = text("Message").unwrap_or_else(|| "no message".into());
    // For a query error the detail repeats the caller's own statement and says
    // what is wrong with it. Other details can hold record contents or
    // authorization data, so they are left out.
    match text("Detail") {
        Some(detail) if matches!(code.as_str(), "4000" | "4001") => {
            format!("{code} {message} ({detail})")
        }
        _ => format!("{code} {message}"),
    }
}

/// One line without control characters, so remote text cannot drive the terminal.
pub fn printable(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(500)
        .collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::{
        clock::tests::FakeClock,
        http::tests::{Fake, reply},
    };
    use serde_json::json;
    use std::cell::RefCell;

    /// Supplies tokens in order and records which ones were reported as refused.
    pub struct FakeTokens {
        pub supply: RefCell<Vec<&'static str>>,
        pub refused: RefCell<Vec<AccessToken>>,
    }

    impl FakeTokens {
        pub fn new(supply: &[&'static str]) -> Self {
            Self {
                supply: RefCell::new(supply.iter().rev().copied().collect()),
                refused: RefCell::default(),
            }
        }
    }

    impl TokenSource for FakeTokens {
        fn access_token<'a>(
            &'a self,
            rejected: Option<&'a AccessToken>,
        ) -> Pending<'a, Result<AccessToken>> {
            self.refused.borrow_mut().extend(rejected.cloned());
            let mut supply = self.supply.borrow_mut();
            // The last token stays valid for as long as it is asked for.
            let next = if supply.len() > 1 {
                supply.pop()
            } else {
                supply.last().copied()
            };
            Box::pin(std::future::ready(Ok(AccessToken::new(
                next.expect("a token source needs a token").into(),
            ))))
        }

        fn reconnect(&self) -> String {
            "Reconnect with `qbo company connect acme`".into()
        }
    }

    pub fn endpoint<'a>(
        transport: &'a dyn Transport,
        clock: &'a dyn Clock,
        tokens: &'a dyn TokenSource,
    ) -> Endpoint<'a> {
        Endpoint {
            transport,
            clock,
            tokens,
            environment: QboEnvironment::Sandbox,
            realm: "123",
        }
    }

    #[tokio::test]
    async fn a_reader_sends_an_authorized_get() {
        let fake = Fake::new([reply(200, &json!({"Customer": {"Id": "7"}}))]);
        let (clock, tokens) = (FakeClock::at(0), FakeTokens::new(&["token-placeholder"]));
        let value = Reader::new(endpoint(&fake, &clock, &tokens))
            .get("customer/7", &[("a", "b c&d")])
            .await
            .unwrap()
            .if_sandbox()
            .unwrap();
        assert_eq!(value["Customer"]["Id"], "7");
        let requests = fake.requests.borrow();
        assert_eq!(requests[0].method(), "GET");
        assert_eq!(
            requests[0].url().as_str(),
            "https://sandbox-quickbooks.api.intuit.com/v3/company/123/customer/7?a=b+c%26d&minorversion=75"
        );
        drop(requests);
        assert_eq!(fake.bearer(0), "token-placeholder");
    }

    #[tokio::test]
    async fn a_refused_token_is_replaced_once_before_access_is_called_gone() {
        let refused = json!({"fault": {"error": [{"message": "AuthenticationFailed",
            "detail": "Token expired: first-token", "code": "3200"}], "type": "AUTHENTICATION"}});
        let (clock, tokens) = (
            FakeClock::at(0),
            FakeTokens::new(&["first-token", "second-token"]),
        );
        let fake = Fake::new([reply(401, &refused), reply(200, &json!({"Item": {}}))]);
        let reader = Reader::new(endpoint(&fake, &clock, &tokens));
        reader.get("item/1", &[]).await.unwrap();
        assert_eq!(
            (fake.bearer(0), fake.bearer(1)),
            ("first-token".into(), "second-token".into())
        );
        assert!(tokens.refused.borrow()[0].is("first-token"));

        fake.push([reply(401, &refused), reply(401, &refused)]);
        let error = reader.get("item/1", &[]).await.unwrap_err().to_string();
        assert!(error.contains("3200 AuthenticationFailed"), "{error}");
        assert!(error.contains("qbo company connect acme"), "{error}");
        assert!(!error.contains("first-token"), "{error}");
    }

    #[tokio::test]
    async fn faults_show_code_message_and_tid_but_never_a_token_or_private_detail() {
        let cases = [
            (
                400,
                json!({"Fault": {"Error": [{"Message": "Error parsing query\u{1b}[2J",
                    "Detail": "QueryParserError: near token-placeholder", "code": "4000"}]}}),
                "4000 Error parsing query [2J (QueryParserError: near [token removed])",
            ),
            (
                400,
                json!({"Fault": {"Error": [{"Message": "Object Not Found",
                    "Detail": "private record text", "code": "610"}]}}),
                "610 Object Not Found",
            ),
            (
                200,
                json!({"QueryResponse": {"Fault": {"Error": [{"Message": "OBJECT name not available",
                    "code": 100}]}}}),
                "100 OBJECT name not available",
            ),
        ];
        for (status, body, expected) in cases {
            let mut answer = reply(status, &body);
            answer.intuit_tid = Some("1-abc".into());
            let fake = Fake::new([answer]);
            let (clock, tokens) = (FakeClock::at(0), FakeTokens::new(&["token-placeholder"]));
            let error = Reader::new(endpoint(&fake, &clock, &tokens))
                .query("SELECT")
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains(expected), "{error}");
            assert!(error.contains("intuit_tid 1-abc"), "{error}");
            assert!(!error.contains("placeholder"), "{error}");
            assert!(!error.contains("private"), "{error}");
        }
    }

    #[tokio::test]
    async fn an_answer_that_is_not_json_is_an_error_without_its_text() {
        let mut answer = reply(200, &Value::Null);
        answer.body = b"private invalid json".to_vec();
        let fake = Fake::new([answer]);
        let (clock, tokens) = (FakeClock::at(0), FakeTokens::new(&["token"]));
        let error = Reader::new(endpoint(&fake, &clock, &tokens))
            .get("item/1", &[])
            .await
            .unwrap_err()
            .to_string();
        assert!(!error.contains("private"), "{error}");
    }
}
