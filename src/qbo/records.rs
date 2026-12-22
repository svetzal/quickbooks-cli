//! Reading any supported record, a page at a time.
use std::collections::HashSet;

use anyhow::{Context, Result, bail, ensure};
use clap::ValueEnum;
use serde_json::Value;

use super::{
    api::Reader,
    contents::{self, Contents},
    date::Date,
};
use crate::table::Table;

/// The most records QuickBooks returns for one query.
const PAGE: usize = 1000;
/// Cells longer than this are cut, because a table is for scanning.
const CELL: usize = 60;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, ValueEnum)]
pub enum RecordKind {
    Account,
    Bill,
    BillPayment,
    Class,
    CompanyInfo,
    CreditMemo,
    Customer,
    Department,
    Deposit,
    Employee,
    Estimate,
    Invoice,
    Item,
    JournalEntry,
    Payment,
    PaymentMethod,
    Preferences,
    Purchase,
    PurchaseOrder,
    RefundReceipt,
    SalesReceipt,
    TaxCode,
    TaxRate,
    Term,
    TimeActivity,
    Transfer,
    Vendor,
    VendorCredit,
}

/// What can be asked of a kind.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Group {
    /// Has a transaction date.
    Transaction,
    /// Can be made inactive, and is then left out unless asked for.
    List,
    /// One per company, so it has no ID to ask for.
    Singleton,
}

use Group::{List, Singleton, Transaction};

/// A heading, and where its value is in the record. The first place that has one wins.
type Column = (&'static str, &'static [&'static str]);

const DATE: Column = ("Date", &["/TxnDate"]);
const NUMBER: Column = ("Number", &["/DocNumber"]);
const CUSTOMER: Column = ("Customer", &["/CustomerRef/name", "/CustomerRef/value"]);
const VENDOR: Column = ("Vendor", &["/VendorRef/name", "/VendorRef/value"]);
const TOTAL: Column = ("Total", &["/TotalAmt"]);
const BALANCE: Column = ("Balance", &["/Balance"]);
const CURRENCY: Column = ("Currency", &["/CurrencyRef/value"]);
const NAME: Column = ("Name", &["/DisplayName", "/FullyQualifiedName", "/Name"]);
const EMAIL: Column = ("Email", &["/PrimaryEmailAddr/Address"]);
const PHONE: Column = ("Phone", &["/PrimaryPhone/FreeFormNumber"]);
const DESCRIPTION: Column = ("Description", &["/Description"]);
const MEMO: Column = ("Memo", &["/PrivateNote"]);
const ACTIVE: Column = ("Active", &["/Active"]);

impl RecordKind {
    pub fn all() -> &'static [Self] {
        Self::value_variants()
    }

    pub fn name(self) -> String {
        self.to_possible_value()
            .expect("no variant is hidden")
            .get_name()
            .to_owned()
    }

    /// QuickBooks' name in queries and answers. In a path it is in lowercase.
    pub fn entity(self) -> &'static str {
        self.facts().0
    }

    pub fn group(self) -> Group {
        self.facts().1
    }

    fn facts(self) -> (&'static str, Group, &'static [Column]) {
        const SALE: &[Column] = &[DATE, NUMBER, CUSTOMER, TOTAL, CURRENCY];
        const OPEN_SALE: &[Column] = &[DATE, NUMBER, CUSTOMER, TOTAL, BALANCE, CURRENCY];
        const OPEN_PURCHASE: &[Column] = &[DATE, NUMBER, VENDOR, TOTAL, BALANCE, CURRENCY];
        const PURCHASE: &[Column] = &[DATE, NUMBER, VENDOR, TOTAL, CURRENCY];
        const PARTY: &[Column] = &[NAME, EMAIL, PHONE, BALANCE, ACTIVE];
        match self {
            Self::Account => (
                "Account",
                List,
                &[
                    NAME,
                    ("Type", &["/AccountType"]),
                    ("Balance", &["/CurrentBalance"]),
                    CURRENCY,
                    ACTIVE,
                ],
            ),
            Self::Bill => ("Bill", Transaction, OPEN_PURCHASE),
            Self::BillPayment => ("BillPayment", Transaction, PURCHASE),
            Self::Class => ("Class", List, &[NAME, ACTIVE]),
            Self::CompanyInfo => (
                "CompanyInfo",
                Singleton,
                &[
                    ("Legal name", &["/LegalName"]),
                    ("Company name", &["/CompanyName"]),
                    ("Country", &["/Country"]),
                ],
            ),
            Self::CreditMemo => ("CreditMemo", Transaction, OPEN_SALE),
            Self::Customer => ("Customer", List, PARTY),
            Self::Department => ("Department", List, &[NAME, ACTIVE]),
            Self::Deposit => (
                "Deposit",
                Transaction,
                &[
                    DATE,
                    ("Account", &["/DepositToAccountRef/name"]),
                    MEMO,
                    TOTAL,
                    CURRENCY,
                ],
            ),
            Self::Employee => ("Employee", List, &[NAME, EMAIL, PHONE, ACTIVE]),
            Self::Estimate => (
                "Estimate",
                Transaction,
                &[
                    DATE,
                    NUMBER,
                    CUSTOMER,
                    TOTAL,
                    CURRENCY,
                    ("Status", &["/TxnStatus"]),
                ],
            ),
            Self::Invoice => (
                "Invoice",
                Transaction,
                &[
                    DATE,
                    NUMBER,
                    CUSTOMER,
                    ("Due", &["/DueDate"]),
                    TOTAL,
                    BALANCE,
                    CURRENCY,
                ],
            ),
            Self::Item => (
                "Item",
                List,
                &[
                    NAME,
                    ("Type", &["/Type"]),
                    ("Price", &["/UnitPrice"]),
                    ACTIVE,
                ],
            ),
            Self::JournalEntry => (
                "JournalEntry",
                Transaction,
                &[DATE, NUMBER, MEMO, TOTAL, CURRENCY],
            ),
            Self::Payment => (
                "Payment",
                Transaction,
                &[
                    DATE,
                    ("Reference", &["/PaymentRefNum"]),
                    CUSTOMER,
                    TOTAL,
                    ("Unapplied", &["/UnappliedAmt"]),
                    CURRENCY,
                ],
            ),
            Self::PaymentMethod => ("PaymentMethod", List, &[NAME, ("Type", &["/Type"]), ACTIVE]),
            Self::Preferences => (
                "Preferences",
                Singleton,
                &[("Home currency", &["/CurrencyPrefs/HomeCurrency/value"])],
            ),
            Self::Purchase => (
                "Purchase",
                Transaction,
                &[
                    DATE,
                    NUMBER,
                    ("Type", &["/PaymentType"]),
                    ("Payee", &["/EntityRef/name"]),
                    ("Paid from", &["/AccountRef/name"]),
                    TOTAL,
                    CURRENCY,
                ],
            ),
            Self::PurchaseOrder => ("PurchaseOrder", Transaction, PURCHASE),
            Self::RefundReceipt => ("RefundReceipt", Transaction, SALE),
            Self::SalesReceipt => ("SalesReceipt", Transaction, SALE),
            Self::TaxCode => ("TaxCode", List, &[NAME, DESCRIPTION, ACTIVE]),
            Self::TaxRate => (
                "TaxRate",
                List,
                &[NAME, ("Percent", &["/RateValue"]), ACTIVE],
            ),
            Self::Term => ("Term", List, &[NAME, ("Due days", &["/DueDays"]), ACTIVE]),
            Self::TimeActivity => (
                "TimeActivity",
                Transaction,
                &[
                    DATE,
                    ("Who", &["/EmployeeRef/name", "/VendorRef/name"]),
                    CUSTOMER,
                    ("Hours", &["/Hours"]),
                    ("Minutes", &["/Minutes"]),
                    DESCRIPTION,
                ],
            ),
            Self::Transfer => (
                "Transfer",
                Transaction,
                &[
                    DATE,
                    ("From", &["/FromAccountRef/name"]),
                    ("To", &["/ToAccountRef/name"]),
                    ("Amount", &["/Amount"]),
                    CURRENCY,
                ],
            ),
            Self::Vendor => ("Vendor", List, PARTY),
            Self::VendorCredit => ("VendorCredit", Transaction, PURCHASE),
        }
    }
}

/// Which records of a kind to read.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub since: Option<Date>,
    pub until: Option<Date>,
    pub include_inactive: bool,
}

impl Filter {
    pub fn check_dates(&self) -> Result<()> {
        if let (Some(since), Some(until)) = (&self.since, &self.until) {
            ensure!(since <= until, "--since {since} is after --until {until}");
        }
        Ok(())
    }

    fn check(&self, kind: RecordKind) -> Result<()> {
        self.check_dates()?;
        ensure!(
            kind.group() == Transaction || (self.since.is_none() && self.until.is_none()),
            "{} records have no transaction date, so --since and --until do not apply. \
             `qbo records kinds` shows which kinds have one",
            kind.name()
        );
        ensure!(
            kind.group() == List || !self.include_inactive,
            "{} records cannot be inactive, so --include-inactive does not apply",
            kind.name()
        );
        Ok(())
    }

    /// ` WHERE ...`, or nothing. A `Date` cannot hold a quote.
    fn condition(&self) -> String {
        let mut parts = Vec::new();
        if let Some(date) = &self.since {
            parts.push(format!("TxnDate >= '{date}'"));
        }
        if let Some(date) = &self.until {
            parts.push(format!("TxnDate <= '{date}'"));
        }
        if self.include_inactive {
            parts.push("Active IN (true, false)".into());
        }
        if parts.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", parts.join(" AND "))
        }
    }
}

/// How many records QuickBooks says match, for comparison with what arrived.
pub async fn count(reader: &Reader<'_>, kind: RecordKind, filter: &Filter) -> Result<usize> {
    if kind.group() == Singleton {
        return Ok(1);
    }
    let statement = format!(
        "SELECT COUNT(*) FROM {}{}",
        kind.entity(),
        filter.condition()
    );
    reader
        .query(&statement)
        .await?
        .try_map(|response| {
            response
                .get("totalCount")
                .and_then(whole_number)
                .ok_or("QuickBooks sent no count")
        })
        .map(|total| total.count(|total| *total))
}

pub fn whole_number(value: &Value) -> Option<usize> {
    usize::try_from(value.as_u64()?).ok()
}

/// Reads up to `limit` records and gives each page to `keep`. Records are
/// ordered by ID so that one page starts where the last one ended, and an ID
/// that comes twice is an error, because then another may have been skipped.
pub async fn pages(
    reader: &Reader<'_>,
    kind: RecordKind,
    filter: &Filter,
    limit: usize,
    keep: &mut dyn FnMut(Contents<Vec<Value>>) -> Result<()>,
) -> Result<()> {
    filter.check(kind)?;
    if kind.group() == Singleton {
        return keep(singleton(reader, kind).await?.map(|record| vec![record]));
    }
    let entity = kind.entity();
    let condition = filter.condition();
    let mut seen = HashSet::new();
    while seen.len() < limit {
        let size = PAGE.min(limit - seen.len());
        let start = seen.len() + 1;
        let page = reader
            .query(&format!(
                "SELECT * FROM {entity}{condition} ORDERBY Id STARTPOSITION {start} MAXRESULTS {size}"
            ))
            .await
            .and_then(|response| {
                response.try_map(|mut response| {
                    // QuickBooks leaves the list out when nothing matches.
                    let records = match response.remove(entity) {
                        None => Vec::new(),
                        Some(Value::Array(records)) => records,
                        Some(_) => return Err("QuickBooks sent no list of records"),
                    };
                    if records.len() > size {
                        return Err("QuickBooks sent more records than were asked for");
                    }
                    for record in &records {
                        let id = record["Id"].as_str().ok_or("a record has no ID")?;
                        if !seen.insert(id.to_owned()) {
                            return Err("QuickBooks sent the same record twice, so another one \
                                        may be missing. The books may have changed while they \
                                        were read; run this again");
                        }
                    }
                    Ok(records)
                })
            })
            .with_context(|| format!("could not read {} records", kind.name()))?;
        let received = page.count(Vec::len);
        if received > 0 {
            keep(page)?;
        }
        if received < size {
            break;
        }
    }
    Ok(())
}

/// Reads up to `limit` records, and says whether there are more.
pub async fn list(
    reader: &Reader<'_>,
    kind: RecordKind,
    filter: &Filter,
    limit: usize,
) -> Result<(Contents<Vec<Value>>, bool)> {
    let mut records = Contents::new(reader.environment(), Vec::new());
    pages(reader, kind, filter, limit.saturating_add(1), &mut |page| {
        records.extend(page);
        Ok(())
    })
    .await?;
    let more = records.count(Vec::len) > limit;
    let records = records.map(|mut records| {
        records.truncate(limit);
        records
    });
    Ok((records, more))
}

pub async fn show(
    reader: &Reader<'_>,
    kind: RecordKind,
    id: Option<&str>,
) -> Result<Contents<Value>> {
    let id = match (kind.group(), id) {
        (Singleton, None) => return singleton(reader, kind).await,
        (Singleton, Some(_)) => bail!(
            "a company has one {} record, so it takes no ID. Run `qbo records show {}`",
            kind.name(),
            kind.name()
        ),
        (_, None) => bail!(
            "which one? Give its ID, as in `qbo records show {} 145`. \
             `qbo records list {}` shows the IDs",
            kind.name(),
            kind.name()
        ),
        (_, Some(id)) => id,
    };
    ensure!(
        (1..=40).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "a QuickBooks ID has only letters, digits and hyphens"
    );
    let entity = kind.entity();
    reader
        .get(&format!("{}/{id}", entity.to_lowercase()), &[])
        .await
        .and_then(|answer| one(answer, entity))
        .with_context(|| format!("could not read {} {id}", kind.name()))
}

/// The one record in the answer to a request for it.
fn one(answer: Contents<Value>, entity: &str) -> Result<Contents<Value>> {
    answer.try_map(|answer| {
        contents::object(answer, entity)
            .map(Value::Object)
            .ok_or("QuickBooks sent an answer without the record")
    })
}

pub async fn company_info(reader: &Reader<'_>) -> Result<Contents<Value>> {
    let answer = reader
        .get(&format!("companyinfo/{}", reader.realm()), &[])
        .await?;
    one(answer, RecordKind::CompanyInfo.entity())
}

async fn singleton(reader: &Reader<'_>, kind: RecordKind) -> Result<Contents<Value>> {
    let entity = kind.entity();
    if kind == RecordKind::CompanyInfo {
        return company_info(reader).await;
    }
    reader
        .query(&format!("SELECT * FROM {entity}"))
        .await?
        .try_map(|mut response| match response.remove(entity) {
            Some(Value::Array(mut records)) if records.len() == 1 => {
                Ok(records.pop().expect("one record, matched above"))
            }
            _ => Err("QuickBooks did not send exactly one record"),
        })
        .with_context(|| format!("could not read {}", kind.name()))
}

/// Accepts one SELECT and nothing after it. The request is a GET whatever the
/// statement says; this makes the refusal clear and immediate.
pub fn single_select(statement: &str) -> Result<&str> {
    let statement = statement.trim();
    let statement = statement.strip_suffix(';').unwrap_or(statement).trim_end();
    ensure!(
        statement
            .split_whitespace()
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("select")),
        "only a SELECT statement can be run, such as \
         `qbo query \"SELECT * FROM Customer WHERE DisplayName LIKE 'A%'\"`"
    );
    let (mut quoted, mut escaped) = (false, false);
    for c in statement.chars() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '\'' => quoted = !quoted,
            ';' if !quoted => bail!("only one statement can be run at a time"),
            _ => {}
        }
    }
    ensure!(!quoted, "the statement has a quote that is not closed");
    Ok(statement)
}

pub fn kinds() -> String {
    let mut table = Table::new(&[
        "Kind",
        "In queries",
        "--since, --until",
        "--include-inactive",
    ]);
    let yes = |answer: bool| if answer { "yes" } else { "" }.to_owned();
    for kind in RecordKind::all() {
        table.row(vec![
            kind.name(),
            kind.entity().into(),
            yes(kind.group() == Transaction),
            yes(kind.group() == List),
        ]);
    }
    table.to_string()
}

pub fn table(kind: RecordKind, records: &[Value]) -> String {
    if records.is_empty() {
        return format!("No {} records match.", kind.name());
    }
    let (_, group, columns) = kind.facts();
    let id: &[Column] = if group == Singleton {
        &[]
    } else {
        &[("ID", &["/Id"])]
    };
    let columns: Vec<_> = id.iter().chain(columns).collect();
    let headings: Vec<_> = columns.iter().map(|(heading, _)| *heading).collect();
    let mut table = Table::new(&headings);
    for record in records {
        table.row(
            columns
                .iter()
                .map(|(heading, places)| cell(heading, record, places))
                .collect(),
        );
    }
    table.to_string()
}

fn cell(heading: &str, record: &Value, places: &[&str]) -> String {
    let Some(value) = places
        .iter()
        .find_map(|place| record.pointer(place).filter(|v| !v.is_null()))
    else {
        return String::new();
    };
    let text = scalar(value);
    if matches!(
        heading,
        "Total" | "Balance" | "Amount" | "Unapplied" | "Price"
    ) {
        return two_places(text);
    }
    if text.chars().count() > CELL {
        let start: String = text.chars().take(CELL - 3).collect();
        return format!("{start}...");
    }
    text
}

/// Pads `12` and `12.5`. Never rounds, so a longer fraction stays visible.
fn two_places(mut text: String) -> String {
    let decimals = text
        .split_once('.')
        .map_or(0, |(_, fraction)| fraction.len());
    if text.bytes().any(|b| b == b'e') || decimals > 2 {
        return text;
    }
    if decimals == 0 {
        text.push('.');
    }
    text.extend(std::iter::repeat_n('0', 2 - decimals));
    text
}

fn scalar(value: &Value) -> String {
    match value {
        Value::String(text) => clean(text),
        Value::Bool(true) => "yes".into(),
        Value::Bool(false) => "no".into(),
        other => other.to_string(),
    }
}

/// One line, however long, without control characters.
fn clean(text: &str) -> String {
    text.replace(char::is_control, " ")
}

/// A whole record as indented lines. Empty fields are left out; `--json` has them.
pub fn outline(record: &Value) -> String {
    let mut lines = Vec::new();
    outline_into(record, 0, &mut lines);
    lines.join("\n")
}

fn outline_into(value: &Value, depth: usize, lines: &mut Vec<String>) {
    let indent = "  ".repeat(depth);
    let Value::Object(fields) = value else {
        lines.push(format!("{indent}{}", scalar(value)));
        return;
    };
    for (name, value) in fields {
        let name = clean(name);
        match value {
            Value::Null => {}
            Value::Object(inner) if inner.is_empty() => {}
            Value::Object(inner) => match reference(inner) {
                Some(text) => lines.push(format!("{indent}{name}: {text}")),
                None => {
                    lines.push(format!("{indent}{name}:"));
                    outline_into(value, depth + 1, lines);
                }
            },
            Value::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    lines.push(format!("{indent}{name} {}:", index + 1));
                    outline_into(item, depth + 1, lines);
                }
            }
            _ => lines.push(format!("{indent}{name}: {}", scalar(value))),
        }
    }
}

/// `{"value": "7", "name": "Acme"}` is how QuickBooks points at another record.
fn reference(fields: &serde_json::Map<String, Value>) -> Option<String> {
    let value = scalar(fields.get("value")?);
    match (fields.get("name"), fields.len()) {
        (None, 1) => Some(value),
        (Some(name), 2) => Some(format!("{} (ID {value})", scalar(name))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        clock::tests::FakeClock,
        http::{
            Reply,
            tests::{Fake, reply},
        },
        qbo::api::tests::{FakeTokens, endpoint},
    };
    use serde_json::json;

    fn page(entity: &str, ids: std::ops::Range<usize>) -> Reply {
        let records: Vec<_> = ids.map(|id| json!({"Id": id.to_string()})).collect();
        reply(200, &json!({"QueryResponse": {entity: records}}))
    }

    fn statements(fake: &Fake) -> Vec<String> {
        fake.requests
            .borrow()
            .iter()
            .filter_map(|r| r.url().query_pairs().find(|(k, _)| k == "query"))
            .map(|(_, v)| v.into_owned())
            .collect()
    }

    async fn listed(
        fake: &Fake,
        kind: RecordKind,
        filter: &Filter,
        limit: usize,
    ) -> Result<(Vec<Value>, bool)> {
        let (clock, tokens) = (FakeClock::at(0), FakeTokens::new(&["token"]));
        let reader = Reader::new(endpoint(fake, &clock, &tokens));
        let (records, more) = list(&reader, kind, filter, limit).await?;
        Ok((records.if_sandbox().unwrap(), more))
    }

    fn dates(since: &str, until: &str) -> Filter {
        Filter {
            since: Some(since.parse().unwrap()),
            until: Some(until.parse().unwrap()),
            include_inactive: false,
        }
    }

    #[tokio::test]
    async fn reading_everything_continues_past_a_thousand_in_a_stable_order() {
        let fake = Fake::new([
            page("Invoice", 0..1000),
            page("Invoice", 1000..2000),
            page("Invoice", 2000..2003),
        ]);
        let (records, more) = listed(&fake, RecordKind::Invoice, &Filter::default(), usize::MAX)
            .await
            .unwrap();
        assert_eq!((records.len(), more), (2003, false));
        assert_eq!(
            statements(&fake),
            [1, 1001, 2001].map(|start| format!(
                "SELECT * FROM Invoice ORDERBY Id STARTPOSITION {start} MAXRESULTS 1000"
            ))
        );
    }

    #[tokio::test]
    async fn a_last_page_that_is_exactly_full_is_followed_by_an_empty_one() {
        let empty = reply(200, &json!({"QueryResponse": {}}));
        let fake = Fake::new([page("Item", 0..1000), empty]);
        let (records, _) = listed(&fake, RecordKind::Item, &Filter::default(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(records.len(), 1000);
    }

    #[tokio::test]
    async fn a_repeated_record_is_an_error_because_another_may_be_missing() {
        let fake = Fake::new([page("Bill", 0..1000), page("Bill", 999..1005)]);
        let error = listed(&fake, RecordKind::Bill, &Filter::default(), usize::MAX)
            .await
            .unwrap_err();
        let error = format!("{error:#}");
        assert!(error.contains("bill") && error.contains("twice"), "{error}");
        assert!(!error.contains("999"), "an ID is record contents: {error}");
    }

    #[tokio::test]
    async fn a_limit_is_kept_and_says_whether_there_is_more() {
        for (available, expected) in [(3, (2, true)), (2, (2, false))] {
            let fake = Fake::new([page("Vendor", 0..available)]);
            let (records, more) = listed(&fake, RecordKind::Vendor, &Filter::default(), 2)
                .await
                .unwrap();
            assert_eq!((records.len(), more), expected);
            assert!(statements(&fake)[0].ends_with("MAXRESULTS 3"));
        }
    }

    #[tokio::test]
    async fn filters_reach_the_query_and_the_count_alike() {
        let fake = Fake::new([
            page("Payment", 0..1),
            reply(200, &json!({"QueryResponse": {"totalCount": 1}})),
            page("Account", 0..1),
        ]);
        let filter = dates("2026-01-01", "2026-03-31");
        listed(&fake, RecordKind::Payment, &filter, 10)
            .await
            .unwrap();
        let (clock, tokens) = (FakeClock::at(0), FakeTokens::new(&["token"]));
        let reader = Reader::new(endpoint(&fake, &clock, &tokens));
        assert_eq!(
            count(&reader, RecordKind::Payment, &filter).await.unwrap(),
            1
        );
        let inactive = Filter {
            include_inactive: true,
            ..Filter::default()
        };
        listed(&fake, RecordKind::Account, &inactive, 10)
            .await
            .unwrap();
        let condition = "WHERE TxnDate >= '2026-01-01' AND TxnDate <= '2026-03-31'";
        assert_eq!(
            statements(&fake),
            [
                format!(
                    "SELECT * FROM Payment {condition} ORDERBY Id STARTPOSITION 1 MAXRESULTS 11"
                ),
                format!("SELECT COUNT(*) FROM Payment {condition}"),
                "SELECT * FROM Account WHERE Active IN (true, false) ORDERBY Id STARTPOSITION 1 \
                 MAXRESULTS 11"
                    .into(),
            ]
        );
    }

    #[tokio::test]
    async fn a_filter_that_does_not_apply_is_refused_without_a_request() {
        let fake = Fake::default();
        let range = dates("2026-01-01", "2026-03-31");
        let backwards = dates("2026-03-31", "2026-01-01");
        let inactive = Filter {
            include_inactive: true,
            ..Filter::default()
        };
        for (kind, filter) in [
            (RecordKind::Customer, &range),
            (RecordKind::Preferences, &range),
            (RecordKind::Invoice, &backwards),
            (RecordKind::Invoice, &inactive),
            (RecordKind::CompanyInfo, &inactive),
        ] {
            assert!(listed(&fake, kind, filter, 10).await.is_err(), "{kind:?}");
        }
        assert!(fake.requests.borrow().is_empty());
    }

    #[tokio::test]
    async fn one_record_is_read_by_kind_and_id() {
        let fake = Fake::new([
            reply(200, &json!({"BillPayment": {"Id": "9"}})),
            reply(200, &json!({"CompanyInfo": {"Id": "1"}})),
            reply(
                200,
                &json!({"QueryResponse": {"Preferences": [{"Id": "1"}]}}),
            ),
        ]);
        let (clock, tokens) = (FakeClock::at(0), FakeTokens::new(&["token"]));
        let reader = Reader::new(endpoint(&fake, &clock, &tokens));
        show(&reader, RecordKind::BillPayment, Some("9"))
            .await
            .unwrap();
        show(&reader, RecordKind::CompanyInfo, None).await.unwrap();
        show(&reader, RecordKind::Preferences, None).await.unwrap();
        let paths: Vec<_> = fake.sent().into_iter().map(|(_, path)| path).collect();
        assert_eq!(
            paths,
            [
                "/v3/company/123/billpayment/9",
                "/v3/company/123/companyinfo/123",
                "/v3/company/123/query",
            ]
        );
        for (kind, id) in [
            (RecordKind::Customer, None),
            (RecordKind::Customer, Some("../bill/9")),
            (RecordKind::Customer, Some("")),
            (RecordKind::Preferences, Some("1")),
        ] {
            assert!(show(&reader, kind, id).await.is_err());
        }
        assert_eq!(fake.sent().len(), 3);
    }

    #[test]
    fn only_one_select_statement_is_accepted() {
        for good in [
            "SELECT * FROM Customer",
            " select Id from Item where Name = 'a;b' ; ",
            r"SELECT * FROM Customer WHERE DisplayName = 'O\'Neil; Sons'",
        ] {
            assert!(single_select(good).is_ok(), "{good}");
        }
        assert_eq!(single_select("SELECT 1;").unwrap(), "SELECT 1");
        for bad in [
            "",
            "DELETE FROM Customer",
            "SELECTED",
            "SELECT * FROM Item; SELECT * FROM Bill",
            "SELECT * FROM Item WHERE Name = 'open",
        ] {
            assert!(single_select(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_table_shows_the_columns_of_its_kind() {
        let text = table(
            RecordKind::Invoice,
            &[
                json!({"Id": "7", "TxnDate": "2026-03-01", "DocNumber": "1001",
                "CustomerRef": {"value": "3", "name": "Example\u{1b}[2J Bakery"},
                "TotalAmt": 1130.5, "Balance": 0, "CurrencyRef": {"value": "CAD"}}),
            ],
        );
        for expected in ["Customer", "1001", "Example [2J Bakery", "1130.50", "0.00"] {
            assert!(text.contains(expected), "{expected} in\n{text}");
        }
        assert!(!text.contains('\u{1b}'));
        assert_eq!(table(RecordKind::Class, &[]), "No class records match.");
        for kind in RecordKind::all() {
            assert!(
                table(*kind, &[json!({"Id": "1"})]).contains("─"),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn money_is_padded_and_never_rounded() {
        for (text, expected) in [
            ("12", "12.00"),
            ("-12.5", "-12.50"),
            ("0.25", "0.25"),
            ("1.2345", "1.2345"),
        ] {
            assert_eq!(two_places(text.into()), expected);
        }
    }

    #[test]
    fn a_record_becomes_an_indented_outline() {
        let text = outline(&json!({
            "CustomerRef": {"value": "3", "name": "Example Bakery"},
            "Empty": null,
            "Line": [{"Amount": 5, "SalesItemLineDetail": {"ItemRef": {"value": "20"}}}],
        }));
        assert_eq!(
            text,
            "CustomerRef: Example Bakery (ID 3)\n\
             Line 1:\n  Amount: 5\n  SalesItemLineDetail:\n    ItemRef: 20"
        );
    }
}
