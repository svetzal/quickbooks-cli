//! What reaches the terminal, for every command line that reads a company's books.
use std::{cell::Cell, collections::BTreeSet, path::PathBuf};

use clap::{CommandFactory, Parser, ValueEnum};
use reqwest::{Request, StatusCode};
use serde_json::{Value, json};

use super::*;
use crate::{
    app::tests::{Machine, PRODUCTION_REALM},
    http::{Pending, Reply, Transport},
    qbo::{
        records::{Group, RecordKind},
        reports::Report,
    },
};

const CANARY: &str = "CANARY";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Answers {
    Records,
    /// The same record two times, so its ID is in question.
    Twice,
    Miscounted,
    Fault,
    FaultWithStatus200,
    FaultOfAnotherShape,
    Forbidden,
    NotJson,
    Text,
    TextForRecords,
}

const FAILURES: [Answers; 7] = [
    Answers::Fault,
    Answers::FaultWithStatus200,
    Answers::FaultOfAnotherShape,
    Answers::Forbidden,
    Answers::NotJson,
    Answers::Text,
    Answers::TextForRecords,
];

/// Answers every request, with the canary wherever a record can hold something.
struct Books {
    answers: Answers,
    requests: Cell<usize>,
}

impl Books {
    fn new(answers: Answers) -> Self {
        Self {
            answers,
            requests: Cell::new(0),
        }
    }

    fn body(&self, request: &Request) -> (u16, Value) {
        let fault = |code: Value, message: Value| {
            json!({"Error": [{"code": code, "Message": message, "Detail": CANARY,
                "element": CANARY}]})
        };
        match self.answers {
            Answers::Fault => {
                let fault = fault(json!("610"), json!("Object Not Found"));
                return (400, json!({"Fault": fault, "Customer": record()}));
            }
            Answers::FaultWithStatus200 => {
                let fault = fault(json!(100), json!("Not available"));
                return (
                    200,
                    json!({"QueryResponse": {"Fault": fault, "Customer": [record()]}}),
                );
            }
            Answers::FaultOfAnotherShape => {
                let fault = fault(json!({"value": CANARY}), json!([CANARY]));
                return (400, json!({"Fault": fault}));
            }
            Answers::Forbidden => return (403, record()),
            Answers::Text => return (200, json!(CANARY)),
            _ => {}
        }
        let path = request.url().path();
        if path.contains("/reports/") {
            if self.answers == Answers::TextForRecords {
                return (200, json!({"Header": CANARY}));
            }
            return (
                200,
                json!({
                    "Header": {"ReportName": CANARY, "Currency": CANARY},
                    "Columns": {"Column": [{"ColTitle": CANARY, "ColType": "Money"}]},
                    "Rows": {"Row": [{"ColData": [{"value": CANARY, "id": CANARY}]}]},
                }),
            );
        }
        let mut query = request.url().query_pairs();
        let Some((_, statement)) = query.find(|(name, _)| name == "query") else {
            let one = path.rsplit('/').nth(1).unwrap();
            let kind = RecordKind::all()
                .iter()
                .find(|kind| kind.entity().to_lowercase() == one)
                .unwrap();
            let record = match self.answers {
                Answers::TextForRecords => json!(CANARY),
                _ => record(),
            };
            return (200, json!({kind.entity(): record}));
        };
        if statement.contains("COUNT(*)") {
            let count = 1 + usize::from(self.answers == Answers::Miscounted);
            return (200, json!({"QueryResponse": {"totalCount": count}}));
        }
        let entity = statement.split(' ').nth(3).unwrap();
        let records = match self.answers {
            Answers::TextForRecords => json!(CANARY),
            Answers::Twice => json!([record(), record()]),
            _ => json!([record()]),
        };
        (200, json!({"QueryResponse": {entity: records}}))
    }
}

impl Transport for Books {
    fn send(&self, request: Request) -> Pending<'_, Result<Reply>> {
        self.requests.set(self.requests.get() + 1);
        let (status, body) = self.body(&request);
        let body = match self.answers {
            Answers::NotJson => format!("{CANARY} is not JSON").into_bytes(),
            _ => serde_json::to_vec(&body).unwrap(),
        };
        Box::pin(std::future::ready(Ok(Reply {
            status: StatusCode::from_u16(status).unwrap(),
            body,
            intuit_tid: None,
        })))
    }
}

fn record() -> Value {
    json!({
        "Id": "CANARY-1", "DisplayName": CANARY, "Name": CANARY, "LegalName": CANARY,
        "CompanyName": CANARY, "Country": CANARY, "FiscalYearStartMonth": CANARY,
        "TotalAmt": CANARY, "CurrencyPrefs": {"HomeCurrency": {"value": CANARY}},
    })
}

/// The commands whose answer is printed or goes to `--output`. An underscore
/// stands for a space within an argument.
fn answers() -> Vec<String> {
    let mut lines = vec!["query SELECT_*_FROM_Customer".to_owned()];
    for kind in RecordKind::all() {
        let id = if kind.group() == Group::Singleton {
            ""
        } else {
            " 1"
        };
        lines.push(format!("records list {}", kind.name()));
        lines.push(format!("records list {} --all --json", kind.name()));
        lines.push(format!("records show {}{id}", kind.name()));
        lines.push(format!("records show {}{id} --json", kind.name()));
    }
    for report in Report::value_variants() {
        let agency = if *report == Report::TaxSummary {
            " --tax-agency 1"
        } else {
            ""
        };
        lines.push(format!("report run {}{agency}", report.name()));
        lines.push(format!("report run {}{agency} --json", report.name()));
    }
    lines
}

/// The other commands that read a company's books.
const OTHER_READS: [&str; 4] = [
    "export books",
    "export books --only customer,company-info,preferences,employee",
    "company show acme",
    "company show acme --json",
];

const DOCUMENTS: [&str; 5] = [
    "document plan estimate sale.json",
    "document plan-send estimate 90 --recipient ap@example.invalid",
    "document execute DIGEST --company acme",
    "document execute DIGEST --company acme --apply",
    "document reconcile DIGEST --id 90",
];

/// What a command returned, and everything that it would have printed.
async fn run_line(machine: &Machine, books: &Books, line: &str) -> (Result<String>, String) {
    let digest = "a".repeat(64);
    let words = std::iter::once("qbo".to_owned()).chain(
        line.split(' ')
            .map(|word| word.replace('_', " ").replace("DIGEST", &digest)),
    );
    let cli = Cli::try_parse_from(words).unwrap();
    let app = App {
        accounting_http: books,
        ..machine.app()
    };
    let paths = Paths {
        journal: "/nonexistent/qbo-sales".into(),
    };
    let result = run(&app, cli, None, &paths).await;
    let said = match &result {
        Ok(text) => text.clone(),
        Err(error) => format!("{error:#}"),
    };
    let printed = format!("{said}\n{}", machine.notices());
    (result, printed)
}

fn assert_private(printed: &str, line: &str, answers: Answers) {
    for secret in [CANARY, PRODUCTION_REALM] {
        assert!(!printed.contains(secret), "{line}, {answers:?}:\n{printed}");
    }
}

#[tokio::test]
async fn a_production_company_never_reaches_the_terminal() {
    let lines = answers().into_iter().map(|line| line + " --output out");
    let lines: Vec<_> = lines.chain(OTHER_READS.map(Into::into)).collect();
    for answers in [Answers::Records, Answers::Twice, Answers::Miscounted]
        .into_iter()
        .chain(FAILURES)
    {
        for line in &lines {
            let machine = Machine::with_production_company();
            let books = Books::new(answers);
            let (result, printed) = run_line(&machine, &books, line).await;
            assert_private(&printed, line, answers);
            assert!(books.requests.get() > 0, "{line} read nothing");
            // A query has no expected form beyond its envelope.
            let any_form = answers == Answers::TextForRecords && line.starts_with("query");
            if FAILURES.contains(&answers) && !any_form {
                assert!(result.is_err(), "{line}, {answers:?}");
            }
            if answers == Answers::Records {
                assert!(result.is_ok(), "{line}: {printed}");
            }
            if line.contains("--output") {
                let files = &machine.files;
                match result {
                    Ok(_) => assert!(files.text("out").contains(CANARY), "{line}"),
                    Err(_) => assert!(files.files.borrow().is_empty(), "{line}"),
                }
            }
        }
    }
}

#[tokio::test]
async fn without_a_file_a_production_company_is_refused_before_any_request() {
    let refusals = answers()
        .into_iter()
        .map(|line| (line, "--output FILE"))
        .chain(DOCUMENTS.map(|line| (line.into(), "sandbox companies only")));
    for (line, reason) in refusals {
        let machine = Machine::with_production_company();
        // Expired, so that the first use of the token would call the broker.
        machine.clock.time.set(1_000_000);
        let books = Books::new(Answers::Records);
        let (result, printed) = run_line(&machine, &books, &line).await;
        assert!(result.is_err(), "{line}");
        assert!(printed.contains(reason), "{line}: {printed}");
        assert_private(&printed, &line, Answers::Records);
        assert_eq!(books.requests.get(), 0, "{line}");
        assert!(machine.broker.sent().is_empty(), "{line}");
    }
}

/// A new command fails here until somebody decides which kind it is.
#[test]
fn every_command_is_covered_or_known_not_to_print_records() {
    const NO_RECORDS: [&str; 10] = [
        "setup",
        // Reads the company's details. Its tests are in company/connect.rs.
        "company connect",
        "company invite",
        "company list",
        "company disconnect",
        "company remove",
        "company allow",
        "company disallow",
        "records kinds",
        "report list",
    ];
    fn collect(command: &clap::Command, path: &str, found: &mut BTreeSet<String>) {
        for sub in command.get_subcommands() {
            let path = format!("{path} {}", sub.get_name()).trim().to_owned();
            if sub.has_subcommands() {
                collect(sub, &path, found);
            } else {
                found.insert(path);
            }
        }
    }
    let mut commands = BTreeSet::new();
    collect(&Cli::command(), "", &mut commands);
    let mut lines = answers();
    lines.extend(OTHER_READS.iter().chain(&DOCUMENTS).map(|l| (*l).into()));
    commands.retain(|command| {
        !NO_RECORDS.contains(&command.as_str())
            && !lines.iter().any(|line| line.starts_with(command.as_str()))
    });
    assert!(commands.is_empty(), "not covered: {commands:?}");
}

#[tokio::test]
async fn an_unusable_file_is_refused_before_any_request() {
    let taken = PathBuf::from("/work/taken");
    for (output, reason) in [
        ("taken", "already exists"),
        ("missing/out", "no such folder"),
        ("/repo/out", "inside the Git working tree /repo"),
        ("link/out", "inside the Git working tree /repo"),
    ] {
        let machine = Machine::with_production_company();
        machine.clock.time.set(1_000_000);
        let files = &machine.files;
        files.add_folder("/repo");
        files.add_folder("/repo/.git");
        files
            .links
            .borrow_mut()
            .insert("/work/link".into(), "/repo".into());
        files
            .files
            .borrow_mut()
            .insert(taken.clone(), b"mine".into());
        let books = Books::new(Answers::Records);
        for line in [
            "records list customer --output",
            "records show customer 1 --output",
            "report run balance-sheet --output",
            "query SELECT --output",
        ] {
            let (result, printed) = run_line(&machine, &books, &format!("{line} {output}")).await;
            assert!(result.is_err());
            assert!(printed.contains(reason), "{printed}");
        }
        if output != "taken" && output != "missing/out" {
            let folder = output.replace("out", "books/2026");
            let (_, printed) = run_line(&machine, &books, &format!("export {folder}")).await;
            assert!(printed.contains(reason), "{printed}");
        }
        assert_eq!(books.requests.get(), 0);
        assert!(machine.broker.sent().is_empty());
        assert_eq!(files.files.borrow().len(), 1);
        assert_eq!(files.text("taken"), "mine");
    }
}

#[tokio::test]
async fn a_capture_says_how_many_records_and_where() {
    let books = Books::new(Answers::Records);
    for (line, expected) in [
        (
            "records list bill --output out",
            "Wrote 1 bill record to out.",
        ),
        (
            "records show bill 1 --output out",
            "Wrote the bill record to out.",
        ),
        (
            "report run cash-flow --output out",
            "Wrote the cash-flow report to out.",
        ),
        (
            "query SELECT_*_FROM_Bill --output out",
            "Wrote the query result to out.",
        ),
    ] {
        let machine = Machine::with_production_company();
        let (result, _) = run_line(&machine, &books, line).await;
        assert_eq!(result.unwrap(), expected);
    }
}

#[tokio::test]
async fn a_sandbox_company_prints_and_a_file_gets_the_same_text() {
    use crate::company::tests::connection;
    let books = Books::new(Answers::Records);
    for line in answers() {
        let machine = Machine::set_up().with_company("acme", &connection("123"));
        machine.files.add_folder("/work/.git");
        let (printed, _) = run_line(&machine, &books, &line).await;
        let printed = printed.unwrap();
        assert!(printed.contains(CANARY), "{line}: {printed}");
        let (said, _) = run_line(&machine, &books, &format!("{line} --output out")).await;
        assert!(!said.unwrap().contains(CANARY), "{line}");
        assert_eq!(machine.files.text("out"), printed + "\n", "{line}");
    }
}
