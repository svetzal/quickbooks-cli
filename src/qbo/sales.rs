//! A narrow set of Canadian service sales. Preparation only reads.
use std::collections::BTreeMap;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{
    api::{Reader, Writer},
    date,
    permit::Grant,
};
use crate::config::QboEnvironment;

mod display;
pub mod journal;

use journal::{Journal, Outcome};

const VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Estimate,
    Invoice,
}
impl Kind {
    fn entity(self) -> &'static str {
        match self {
            Self::Estimate => "Estimate",
            Self::Invoice => "Invoice",
        }
    }
    pub fn path(self) -> &'static str {
        match self {
            Self::Estimate => "estimate",
            Self::Invoice => "invoice",
        }
    }
}

/// Deliberately not an unrestricted Intuit payload. Money is decimal text.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Sale {
    pub customer: String,
    pub date: String,
    pub due_date: Option<String>,
    pub terms: Option<String>,
    pub recipient: Option<String>,
    pub doc_number: Option<String>,
    pub note: String,
    pub lines: Vec<Line>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Line {
    pub item: String,
    pub description: String,
    pub quantity: u32,
    pub rate: String,
    pub tax_code: String,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    version: u32,
    environment: QboEnvironment,
    realm: String,
    kind: Kind,
    operation: String,
    source: Value,
    /// Remote evidence and calculated totals are included in the digest.
    review: Value,
    payload: Value,
}

/// Everything here is made to be read and approved on a screen, and the journal
/// keeps it, so it is for sandbox companies only.
pub fn sandbox_only(environment: QboEnvironment) -> Result<()> {
    ensure!(environment == QboEnvironment::Sandbox, SANDBOX_ONLY);
    Ok(())
}
const SANDBOX_ONLY: &str = "`qbo document` works with sandbox companies only. It prints customers, \
     addresses and amounts, and production writes are disabled in this release";

fn id(value: &str) -> Result<()> {
    ensure!(
        !value.is_empty() && value.len() <= 40 && value.bytes().all(|b| b.is_ascii_digit()),
        "expected numeric QuickBooks ID"
    );
    Ok(())
}
fn email(value: &str) -> Result<()> {
    ensure!(
        value.len() <= 254
            && value.is_ascii()
            && !value
                .bytes()
                .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
            && value.matches('@').count() == 1
            && value.split('@').all(|s| !s.is_empty())
            && !value.contains([',', ';', '?', '#', '&']),
        "one explicit email recipient required"
    );
    Ok(())
}
/// Support only a single historic effective rate agreeing with the current rate.
/// Multiple schedules need broader date semantics and remain unsupported.
fn effective_rate_date(tax: &Value, txn_date: &str, percent: i64) -> Result<Option<String>> {
    if tax["EffectiveTaxRate"].is_null() {
        return Ok(None);
    }
    let rates = tax["EffectiveTaxRate"]
        .as_array()
        .context("invalid effective rates")?;
    ensure!(
        rates.len() == 1,
        "multiple or empty effective rates unsupported"
    );
    let effective = text(&rates[0], "EffectiveDate")?;
    let day = effective.get(..10).context("invalid effective date")?;
    date::check(day)?;
    ensure!(
        supported_effective_timestamp(effective) && day <= txn_date,
        "future or malformed effective tax date unsupported"
    );
    ensure!(
        cents(&rates[0]["RateValue"].to_string())? == percent,
        "effective tax rate differs from current rate"
    );
    Ok(Some(effective.into()))
}
// This release handles midnight effective dates with an explicit UTC offset.
fn supported_effective_timestamp(value: &str) -> bool {
    let b = value.as_bytes();
    if b.get(10..19) != Some(b"T00:00:00") {
        return false;
    }
    if b.get(19..) == Some(b"Z") {
        return true;
    }
    b.len() == 25
        && matches!(b[19], b'+' | b'-')
        && b[22] == b':'
        && [20, 21, 23, 24].iter().all(|&i| b[i].is_ascii_digit())
        && &value[20..22] <= "23"
        && &value[23..25] <= "59"
}
struct TaxBase {
    base: i64,
    percent: i64,
    name: String,
}
/// Fixed two-place decimal, checked integer arithmetic throughout; no f64.
fn cents(text: &str) -> Result<i64> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    ensure!(
        !whole.is_empty()
            && whole.len() <= 9
            && fraction.len() <= 2
            && whole.bytes().all(|b| b.is_ascii_digit())
            && fraction.bytes().all(|b| b.is_ascii_digit()),
        "expected nonnegative decimal with at most two fractional places"
    );
    Ok(whole.parse::<i64>()? * 100
        + match fraction.len() {
            0 => 0,
            1 => fraction.parse::<i64>()? * 10,
            _ => fraction.parse()?,
        })
}
fn money(n: i64) -> String {
    format!("{}.{:02}", n / 100, n % 100)
}
fn number(n: i64) -> Result<Value> {
    Ok(serde_json::from_str(&money(n))?)
}
fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key].as_str().context("required QuickBooks field missing")
}
fn active(v: &Value) -> Result<()> {
    ensure!(v["Active"] == true, "inactive or unknown reference");
    Ok(())
}
fn canonical(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let sorted: BTreeMap<_, _> = m.iter().map(|(k, v)| (k.clone(), canonical(v))).collect();
            json!(sorted)
        }
        Value::Array(a) => Value::Array(a.iter().map(canonical).collect()),
        _ => v.clone(),
    }
}
impl Proposal {
    pub fn digest(&self) -> Result<String> {
        digest_value(&serde_json::to_value(self)?)
    }
    /// Local check, before any HTTP: the proposal belongs to the active connection.
    fn check_binding(&self, environment: QboEnvironment, realm: &str) -> Result<()> {
        ensure!(
            self.version == VERSION,
            "unsupported proposal format; prepare a new proposal"
        );
        ensure!(
            self.environment == environment,
            "proposal environment differs from the active connection; prepare a new proposal"
        );
        ensure!(
            self.realm == realm,
            "proposal company differs from the active connection; prepare a new proposal"
        );
        Ok(())
    }
    /// Write capability is sandbox only in this release, including sending.
    pub fn check_writable(&self, environment: QboEnvironment, realm: &str) -> Result<()> {
        ensure!(
            environment == QboEnvironment::Sandbox && self.environment == QboEnvironment::Sandbox,
            "production writes, including sending, are disabled in this release"
        );
        self.check_binding(environment, realm)
    }

    pub fn belongs_to(&self, environment: QboEnvironment, realm: &str) -> bool {
        self.environment == environment && self.realm == realm
    }

    /// The permission this proposal needs.
    pub fn grant(&self) -> Result<Grant> {
        match (self.operation.as_str(), self.kind) {
            ("create", Kind::Estimate) => Ok(Grant::CreateEstimate),
            ("create", Kind::Invoice) => Ok(Grant::CreateInvoice),
            ("send", Kind::Estimate) => Ok(Grant::SendEstimate),
            ("send", Kind::Invoice) => Ok(Grant::SendInvoice),
            _ => bail!("unsupported proposal operation"),
        }
    }

    /// The one request that executing this proposal sends.
    pub fn write(&self) -> Result<Write<'_>> {
        match self.operation.as_str() {
            "create" => Ok(Write {
                path: self.kind.path().into(),
                send_to: None,
                body: Some(&self.payload),
            }),
            "send" => Ok(Write {
                path: format!("{}/{}/send", self.kind.path(), text(&self.source, "id")?),
                send_to: Some(text(&self.source, "recipient")?),
                body: None,
            }),
            _ => bail!("unsupported proposal operation"),
        }
    }

    /// One line for a person, once QuickBooks has confirmed the outcome.
    pub fn outcome(&self, document: &Value) -> String {
        let name = self.kind.path();
        let id = document["Id"].as_str().unwrap_or("without an ID");
        let number = document["DocNumber"]
            .as_str()
            .map_or_else(String::new, |n| format!(", number {n}"));
        let total = &document["TotalAmt"];
        let currency = document["CurrencyRef"]["value"].as_str().unwrap_or("");
        match self.operation.as_str() {
            "send" => format!(
                "Sent {name} {id}{number} to {}.",
                self.source["recipient"].as_str().unwrap_or("its recipient")
            ),
            _ => format!("Created {name} {id}{number}, total {total} {currency}."),
        }
    }

    /// Human-readable exact proposal, ending with its digest.
    pub fn display(&self) -> Result<String> {
        display::render(self, &self.digest()?)
    }
}

/// The parts of a write request that the proposal decides.
pub struct Write<'a> {
    pub path: String,
    pub send_to: Option<&'a str>,
    pub body: Option<&'a Value>,
}

/// Reads that prepare and check sales documents.
pub struct Sales<'a> {
    reader: Reader<'a>,
}
impl<'a> Sales<'a> {
    pub fn new(reader: Reader<'a>) -> Result<Self> {
        sandbox_only(reader.environment())?;
        Ok(Self { reader })
    }
    async fn query(&self, statement: &str) -> Result<Map<String, Value>> {
        let response = self.reader.query(statement).await?;
        response.if_sandbox().context(SANDBOX_ONLY)
    }
    async fn lookup(&self, entity: &str, key: &str) -> Result<Value> {
        id(key)?;
        let path = format!("{}/{key}", entity.to_lowercase());
        let mut body = self
            .reader
            .get(&path, &[])
            .await
            .with_context(|| format!("could not read {path}; no document operation attempted"))?
            .if_sandbox()
            .context(SANDBOX_ONLY)?;
        let value = body[entity].take();
        ensure!(value.is_object(), "missing entity in response");
        // CompanyInfo is addressed by the company ID but has an ID of its own.
        ensure!(
            entity == "CompanyInfo" || text(&value, "Id")? == key,
            "lookup returned wrong ID"
        );
        Ok(value)
    }
    async fn preferences(&self) -> Result<Value> {
        let response = self.query("SELECT * FROM Preferences").await?;
        match response.get("Preferences").and_then(Value::as_array) {
            Some(values) if values.len() == 1 => Ok(values[0].clone()),
            _ => bail!("expected exactly one preferences result"),
        }
    }
    async fn check_doc_number(&self, kind: Kind, doc: &str) -> Result<()> {
        // The restricted alphabet is validated before building this query.
        let query = format!(
            "SELECT * FROM {} WHERE DocNumber = '{}' MAXRESULTS 1",
            kind.entity(),
            doc
        );
        let result = self.query(&query).await?;
        if let Some(matches) = result.get(kind.entity()) {
            ensure!(
                matches
                    .as_array()
                    .context("invalid duplicate query result")?
                    .is_empty(),
                "duplicate document number; prepare with a different reviewed number"
            );
        }
        Ok(())
    }
    async fn company(&self) -> Result<Value> {
        let company = self.lookup("CompanyInfo", self.reader.realm()).await?;
        let prefs = self.preferences().await?;
        ensure!(
            company["Country"] == "CA",
            "only Canadian companies supported"
        );
        ensure!(
            prefs["CurrencyPrefs"]["HomeCurrency"]["value"] == "CAD",
            "only home-CAD transactions supported"
        );
        ensure!(
            prefs["TaxPrefs"]["UsingSalesTax"] == true,
            "sales tax setup required"
        );
        ensure!(
            !text(&company, "CompanyName")?.is_empty(),
            "company identity missing"
        );
        Ok(json!({"company":company,"preferences":prefs}))
    }
    pub async fn prepare(&self, kind: Kind, sale: Sale) -> Result<Proposal> {
        id(&sale.customer)?;
        if let Some(recipient) = &sale.recipient {
            email(recipient)?;
        }
        date::check(&sale.date)?;
        ensure!(
            !sale.lines.is_empty()
                && sale.lines.len() <= 50
                && sale.note.len() <= 1000
                && !sale.note.chars().any(char::is_control),
            "unsupported lines or note"
        );
        match kind {
            Kind::Invoice => {
                let due = sale
                    .due_date
                    .as_deref()
                    .context("invoice requires explicit due date")?;
                date::check(due)?;
                ensure!(due >= sale.date.as_str(), "due date precedes transaction");
            }
            Kind::Estimate => ensure!(
                sale.due_date.is_none() && sale.terms.is_none(),
                "estimate does not support terms or due date"
            ),
        }
        let identity = self.company().await?;
        let prefs = &identity["preferences"]["SalesFormsPrefs"];
        if kind == Kind::Estimate {
            ensure!(prefs["AllowEstimates"] == true, "estimates must be enabled");
        }
        match prefs["CustomTxnNumbers"].as_bool() {
            Some(true) => {
                let doc = sale
                    .doc_number
                    .as_deref()
                    .context("explicit reviewed document number required")?;
                ensure!(
                    !doc.is_empty()
                        && doc.len() <= 21
                        && doc
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
                    "document number must be at most 21 ASCII letters, digits, hyphens or underscores"
                );
                self.check_doc_number(kind, doc).await?;
            }
            Some(false) => ensure!(
                sale.doc_number.is_none(),
                "custom document numbers disabled"
            ),
            None => bail!("document numbering preference missing"),
        }
        let customer = self.lookup("Customer", &sale.customer).await?;
        active(&customer)?;
        ensure!(
            customer["CurrencyRef"]["value"]
                .as_str()
                .is_none_or(|s| s == "CAD"),
            "customer currency unsupported"
        );
        ensure!(
            customer["IsProject"].as_bool() != Some(true),
            "projects unsupported"
        );
        let terms = if let Some(key) = &sale.terms {
            let t = self.lookup("Term", key).await?;
            active(&t)?;
            Some(t)
        } else {
            None
        };
        let mut evidence = Vec::new();
        let mut lines = Vec::new();
        let mut subtotal = 0_i64;
        let mut bases: BTreeMap<String, TaxBase> = BTreeMap::new();
        for line in &sale.lines {
            ensure!(
                line.quantity > 0
                    && line.quantity <= 10000
                    && !line.description.is_empty()
                    && line.description.len() <= 1000
                    && !line.description.chars().any(char::is_control),
                "unsupported service line"
            );
            let rate = cents(&line.rate)?;
            ensure!(rate > 0, "positive service rate required");
            let amount = rate
                .checked_mul(i64::from(line.quantity))
                .context("amount overflow")?;
            subtotal = subtotal.checked_add(amount).context("subtotal overflow")?;
            let item = self.lookup("Item", &line.item).await?;
            active(&item)?;
            ensure!(item["Type"] == "Service", "only service items supported");
            let code = self.lookup("TaxCode", &line.tax_code).await?;
            active(&code)?;
            let details = code["SalesTaxRateList"]["TaxRateDetail"]
                .as_array()
                .context("sales tax rate details required")?;
            ensure!(
                details.len() == 1
                    && details[0]["TaxTypeApplicable"] == "TaxOnAmount"
                    && details[0]["TaxOrder"] == 0,
                "only one non-compounding sales rate supported"
            );
            let rate_id = text(&details[0]["TaxRateRef"], "value")?;
            let tax = self.lookup("TaxRate", rate_id).await?;
            active(&tax)?;
            ensure!(
                tax["SpecialTaxType"].as_str().is_none_or(|s| s == "NONE"),
                "special taxes unsupported"
            );
            let percent = cents(&tax["RateValue"].to_string())?;
            let effective_date = effective_rate_date(&tax, &sale.date, percent)?;
            ensure!(percent <= 10000, "unsupported tax percentage");
            let entry = bases.entry(rate_id.to_string()).or_insert(TaxBase {
                base: 0,
                percent,
                name: text(&tax, "Name")?.to_string(),
            });
            ensure!(
                entry.percent == percent,
                "tax rate changed during preparation"
            );
            entry.base = entry
                .base
                .checked_add(amount)
                .context("tax base overflow")?;
            evidence.push(json!({"description":line.description,"item":item,"tax_code":code,"tax_rate":tax,"selected_rate":money(percent),"effective_date":effective_date,"quantity":line.quantity,"rate":money(rate),"amount":money(amount)}));
            lines.push(json!({"Amount":number(amount)?,"Description":line.description,"DetailType":"SalesItemLineDetail","SalesItemLineDetail":{"ItemRef":{"value":line.item},"Qty":line.quantity,"UnitPrice":number(rate)?,"TaxCodeRef":{"value":line.tax_code}}}));
        }
        let mut estimated_tax = 0_i64;
        let mut taxes = Vec::new();
        for (rate_id, t) in &bases {
            // Percent is held in hundredths, so base * percent is in 1/10000 cents.
            let tax = t
                .base
                .checked_mul(t.percent)
                .context("tax overflow")?
                .checked_add(5000)
                .context("tax rounding overflow")?
                / 10000;
            estimated_tax = estimated_tax
                .checked_add(tax)
                .context("tax total overflow")?;
            taxes.push(json!({"tax_rate":rate_id,"name":t.name,"percent":money(t.percent),"base":money(t.base),"estimated_tax":money(tax)}));
        }
        let total = subtotal
            .checked_add(estimated_tax)
            .context("total overflow")?;
        ensure!(
            total <= 99_999_999_999,
            "total exceeds supported decimal range"
        );
        let mut payload = json!({"CustomerRef":{"value":sale.customer},"TxnDate":sale.date,"CurrencyRef":{"value":"CAD"},"GlobalTaxCalculation":"TaxExcluded","Line":lines,"CustomerMemo":{"value":sale.note},"EmailStatus":"NotSet"});
        if let Some(recipient) = &sale.recipient {
            payload["BillEmail"] = json!({"Address":recipient});
        }
        if let Some(doc) = &sale.doc_number {
            payload["DocNumber"] = json!(doc);
        }
        if let Some(due) = &sale.due_date {
            payload["DueDate"] = json!(due);
        }
        if let Some(key) = &sale.terms {
            payload["SalesTermRef"] = json!({"value":key});
        }
        Ok(Proposal {
            version: VERSION,
            environment: self.reader.environment(),
            realm: self.reader.realm().into(),
            kind,
            operation: "create".into(),
            source: serde_json::to_value(&sale)?,
            review: json!({"identity":identity,"customer":customer,"terms":terms,"lines":evidence,"taxes":taxes,"currency":"CAD","tax_basis":"amounts exclude tax (GlobalTaxCalculation TaxExcluded); estimate rounds half up per rate on the aggregate base","subtotal":money(subtotal),"estimated_tax":money(estimated_tax),"estimated_total":money(total),"recipient":sale.recipient,"date":sale.date,"due_date":sale.due_date,"note":sale.note}),
            payload,
        })
    }
    pub async fn prepare_send(&self, kind: Kind, key: &str, recipient: &str) -> Result<Proposal> {
        id(key)?;
        email(recipient)?;
        let identity = self.company().await?;
        let document = self.lookup(kind.entity(), key).await?;
        ensure!(
            document["CurrencyRef"]["value"] == "CAD"
                && document["GlobalTaxCalculation"] == "TaxExcluded"
                && document["EmailStatus"] == "NotSet",
            "only unsent CAD tax-excluded documents supported"
        );
        if !document["ExchangeRate"].is_null() {
            ensure!(
                cents(&document["ExchangeRate"].to_string())? == 100,
                "exchange conversion unsupported"
            );
        }
        text(&document, "SyncToken")?;
        ensure!(
            document["TotalAmt"].is_number() && document["TxnTaxDetail"]["TotalTax"].is_number(),
            "remote totals required"
        );
        let lines = document["Line"]
            .as_array()
            .context("remote lines required")?;
        ensure!(
            !lines.is_empty()
                && lines.iter().all(|l| matches!(
                    l["DetailType"].as_str(),
                    Some("SalesItemLineDetail" | "SubTotalLineDetail")
                )),
            "unsupported remote line type"
        );
        // Only documents created and recorded by this release can be sent (checked by journal).
        Ok(Proposal {
            version: VERSION,
            environment: self.reader.environment(),
            realm: self.reader.realm().into(),
            kind,
            operation: "send".into(),
            source: json!({"id":key,"recipient":recipient}),
            review: json!({"identity":identity,"document":document,"recipient":recipient}),
            payload: Value::Null,
        })
    }
    /// Resolves an unknown outcome by reading one named document. It never
    /// sends a POST; a mismatch or an unsent document leaves the outcome unknown.
    pub async fn reconcile(
        &self,
        proposal: &Proposal,
        journal: &Journal<'_>,
        document_id: &str,
    ) -> Result<Value> {
        proposal.check_binding(self.reader.environment(), self.reader.realm())?;
        id(document_id)?;
        let digest = proposal.digest()?;
        match journal.outcome(&digest)? {
            Outcome::Confirmed(document) => return Ok(document),
            Outcome::NotAttempted => {
                bail!("no execution attempt is recorded for this proposal; nothing to reconcile")
            }
            Outcome::Unknown => {}
        }
        if proposal.operation == "send" {
            ensure!(
                text(&proposal.source, "id")? == document_id,
                "send reconciliation must read the proposal's own document"
            );
        }
        let document = self.lookup(proposal.kind.entity(), document_id).await?;
        match proposal.operation.as_str() {
            "create" => ensure!(
                matches_payload(&proposal.payload, &document),
                "remote document does not match the proposed payload; nothing recorded"
            ),
            "send" => {
                ensure!(
                    document["EmailStatus"] == "EmailSent",
                    "QuickBooks does not report this document as sent. The outcome stays unknown and this release will not resend it; handle sending manually in QuickBooks"
                );
            }
            _ => bail!("unsupported proposal operation"),
        }
        journal.complete(&digest, proposal, &document)?;
        Ok(document)
    }
}

/// Performs the one permitted write, at most once ever for its digest.
pub async fn execute(writer: &Writer<'_>, journal: &Journal<'_>) -> Result<Value> {
    let proposal = writer.permit().proposal();
    let digest = proposal.digest()?;
    if let Some(result) = journal.result(&digest)? {
        return Ok(result);
    }
    let sales = Sales::new(writer.reader())?;
    let current = match proposal.operation.as_str() {
        "create" => {
            sales
                .prepare(
                    proposal.kind,
                    serde_json::from_value(proposal.source.clone())?,
                )
                .await?
        }
        "send" => {
            sales
                .prepare_send(
                    proposal.kind,
                    text(&proposal.source, "id")?,
                    text(&proposal.source, "recipient")?,
                )
                .await?
        }
        _ => bail!("unsupported proposal operation"),
    };
    ensure!(
        &current == proposal,
        "preflight changed: QuickBooks no longer matches what this proposal shows. Plan and \
         review it again"
    );
    if proposal.operation == "send" {
        journal.require_created(proposal)?;
    }
    let request_id = uuid::Uuid::new_v4().to_string();
    let request = writer.prepare(&request_id).await?;
    // The durable claim comes before the POST. Every failure after it is an unknown outcome.
    journal.claim(proposal, &digest, &request_id)?;
    let unknown = || {
        format!(
            "the write is not confirmed and its outcome is unknown. Do not run it again. Find the \
             document in QuickBooks, then record it with \
             `qbo document reconcile {digest} --id DOCUMENT_ID`"
        )
    };
    let body = request.send().await.with_context(unknown)?;
    let document = body
        .get(proposal.kind.entity())
        .with_context(unknown)
        .and_then(|document| {
            id(text(document, "Id")?).with_context(unknown)?;
            Ok(document)
        })?;
    if proposal.operation == "send" {
        ensure!(
            document["Id"] == proposal.source["id"] && document["EmailStatus"] == "EmailSent",
            unknown()
        );
    } else {
        ensure!(document["EmailStatus"] == "NotSet", unknown());
    }
    journal.complete(&digest, proposal, document)?;
    Ok(document.clone())
}

/// True when every proposed field and service line is present remotely with the
/// same value. QuickBooks adds IDs, names, totals and subtotal lines.
fn matches_payload(payload: &Value, document: &Value) -> bool {
    let Some(remote) = document["Line"].as_array() else {
        return false;
    };
    let supported = remote.iter().all(|l| {
        matches!(
            l["DetailType"].as_str(),
            Some("SalesItemLineDetail" | "SubTotalLineDetail")
        )
    });
    let services: Vec<Value> = remote
        .iter()
        .filter(|l| l["DetailType"] == "SalesItemLineDetail")
        .cloned()
        .collect();
    let mut header = payload.clone();
    let lines = header
        .as_object_mut()
        .and_then(|m| m.remove("Line"))
        .unwrap_or(Value::Null);
    supported && subset(&header, document) && subset(&lines, &Value::Array(services))
}
fn subset(expected: &Value, actual: &Value) -> bool {
    match (expected, actual) {
        (Value::Object(e), Value::Object(a)) => e
            .iter()
            .all(|(k, v)| a.get(k).is_some_and(|av| subset(v, av))),
        (Value::Array(e), Value::Array(a)) => {
            e.len() == a.len() && e.iter().zip(a).all(|(e, a)| subset(e, a))
        }
        // Compare decimal text in cents, so 2 and 2.0 agree without float arithmetic.
        (Value::Number(e), Value::Number(a)) => {
            e == a
                || matches!(
                    (cents(&e.to_string()), cents(&a.to_string())),
                    (Ok(x), Ok(y)) if x == y
                )
        }
        _ => expected == actual,
    }
}

fn digest_value(value: &Value) -> Result<String> {
    Ok(ring::digest::digest(
        &ring::digest::SHA256,
        &serde_json::to_vec(&canonical(value))?,
    )
    .as_ref()
    .iter()
    .map(|b| format!("{b:02x}"))
    .collect())
}

#[cfg(test)]
pub mod tests;
