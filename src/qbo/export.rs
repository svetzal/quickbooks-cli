//! Copies a company's records to private local files and checks that each kind
//! arrived whole, by comparing with QuickBooks' own count.
use std::path::Path;

use anyhow::{Result, bail};
use serde_json::{Map, Value, json};

use super::{
    api::{QuickBooksError, Reader},
    contents::Folder,
    records::{self, Filter, Group, RecordKind},
};
use crate::{app::App, clock::iso_time, company::Alias, session::Session};

/// Records about people, exported only when they are asked for by name.
const PERSONAL: [RecordKind; 2] = [RecordKind::Employee, RecordKind::TimeActivity];
const MANIFEST: &str = "manifest.json";

pub struct Request<'a> {
    /// Kinds asked for by name. Empty means the default selection.
    pub only: &'a [RecordKind],
    pub dates: Filter,
}

/// What happened to one kind.
struct Copied {
    kind: RecordKind,
    written: usize,
    expected: Option<usize>,
    error: Option<String>,
}

impl Copied {
    fn file(&self) -> String {
        format!("{}.jsonl", self.kind.name())
    }

    fn is_whole(&self) -> bool {
        self.error.is_none() && self.expected == Some(self.written)
    }

    fn problem(&self) -> String {
        match (&self.error, self.expected) {
            (Some(error), _) => format!("{}: {error}", self.kind.name()),
            (None, Some(expected)) => format!(
                "{}: wrote {} but QuickBooks counts {expected}",
                self.kind.name(),
                self.written
            ),
            (None, None) => format!("{}: not counted", self.kind.name()),
        }
    }
}

/// Exports for one session. The returned text says what was written and left out.
/// It, the notices and the errors hold counts, kinds and fault codes only.
pub async fn export(
    app: &App<'_>,
    session: &Session<'_>,
    directory: &Path,
    request: &Request<'_>,
) -> Result<String> {
    let reader = session.reader();
    request.dates.check_dates()?;
    let kinds = selection(request.only);
    let started = app.clock.now();
    let folder = Folder::prepare(app.files, reader.environment(), directory)?;
    let mut results = Vec::new();
    for kind in &kinds {
        let (copied, stop) = copy(&reader, &folder, *kind, &request.dates).await?;
        app.console.notice(&if copied.is_whole() {
            format!("  {}: {}", kind.name(), copied.written)
        } else {
            format!("  {}", copied.problem())
        });
        results.push(copied);
        if stop {
            break;
        }
    }
    let not_read = &kinds[results.len()..];
    let manifest = manifest(
        &session.alias,
        &reader,
        started,
        request,
        &results,
        not_read,
    );
    folder.append(MANIFEST, &serde_json::to_vec_pretty(&manifest)?)?;

    let mut problems: Vec<_> = results
        .iter()
        .filter(|copied| !copied.is_whole())
        .map(Copied::problem)
        .collect();
    if !not_read.is_empty() {
        problems.push(format!("not read: {}", names(not_read)));
    }
    if !problems.is_empty() {
        bail!(
            "the export is not complete. {}. {MANIFEST} records this. Export again to a new \
             folder, and use --only to choose kinds",
            problems.join("; ")
        );
    }
    let total: usize = results.iter().map(|copied| copied.written).sum();
    let mut output = format!(
        "Exported {total} records of {} kinds. Every count matches QuickBooks.",
        results.len()
    );
    if request.only.is_empty() {
        output.push_str(&format!(
            "\nLeft out: {}. They hold personal information; name them with --only to export them.",
            names(&PERSONAL)
        ));
    }
    if request.dates.since.is_some() || request.dates.until.is_some() {
        output.push_str("\nThe dates limit transactions only. Other kinds are exported in full.");
    }
    Ok(output)
}

fn selection(only: &[RecordKind]) -> Vec<RecordKind> {
    RecordKind::all()
        .iter()
        .copied()
        .filter(|kind| {
            if only.is_empty() {
                !PERSONAL.contains(kind)
            } else {
                only.contains(kind)
            }
        })
        .collect()
}

/// Dates apply to transactions. List records come with their inactive ones,
/// because transactions still refer to those.
fn filter(kind: RecordKind, dates: &Filter) -> Filter {
    match kind.group() {
        Group::Transaction => Filter {
            include_inactive: false,
            ..dates.clone()
        },
        Group::List => Filter {
            include_inactive: true,
            ..Filter::default()
        },
        Group::Singleton => Filter::default(),
    }
}

/// Copies one kind. The flag says whether to stop: a refused query concerns
/// this kind alone, and any other failure would meet the next kind as well.
async fn copy(
    reader: &Reader<'_>,
    folder: &Folder<'_>,
    kind: RecordKind,
    dates: &Filter,
) -> Result<(Copied, bool)> {
    let mut copied = Copied {
        kind,
        written: 0,
        expected: None,
        error: None,
    };
    let file = copied.file();
    // Every kind that was read has a file, even when it is empty.
    folder.append(&file, b"")?;
    let filter = filter(kind, dates);
    let mut written = 0;
    let mut disk = Ok(());
    let read = records::pages(reader, kind, &filter, usize::MAX, &mut |page| {
        if let Err(error) = folder.append_records(&file, &page) {
            disk = Err(error);
            bail!("the file could not be written");
        }
        written += page.count(Vec::len);
        Ok(())
    })
    .await;
    disk?;
    copied.written = written;
    let counted = match read {
        Ok(()) => records::count(reader, kind, &filter).await,
        Err(error) => Err(error),
    };
    let mut stop = false;
    match counted {
        Ok(expected) => copied.expected = Some(expected),
        Err(error) => {
            let refused = error
                .downcast_ref::<QuickBooksError>()
                .is_some_and(|refusal| matches!(refusal.status, 200 | 400));
            stop = !refused;
            copied.error = Some(format!("{error:#}"));
        }
    }
    Ok((copied, stop))
}

fn manifest(
    alias: &Alias,
    reader: &Reader<'_>,
    started: u64,
    request: &Request<'_>,
    results: &[Copied],
    not_read: &[RecordKind],
) -> Value {
    let date = |date: &Option<super::date::Date>| date.as_ref().map(ToString::to_string);
    let counts: Map<_, _> = results
        .iter()
        .map(|copied| {
            (
                copied.kind.name(),
                json!({
                    "file": copied.file(),
                    "written": copied.written,
                    "counted_by_quickbooks": copied.expected,
                    "error": copied.error,
                }),
            )
        })
        .collect();
    let left_out: Vec<_> = RecordKind::all()
        .iter()
        .filter(|kind| !not_read.contains(kind) && !results.iter().any(|r| r.kind == **kind))
        .map(|kind| kind.name())
        .collect();
    json!({
        "company": alias,
        "environment": reader.environment(),
        "started_at": iso_time(started),
        "complete": not_read.is_empty() && results.iter().all(Copied::is_whole),
        "filters": {
            "transactions_since": date(&request.dates.since),
            "transactions_until": date(&request.dates.until),
            "inactive_list_records": "included",
        },
        "kinds": counts,
        "not_requested": left_out,
        "not_read": not_read.iter().map(|kind| kind.name()).collect::<Vec<_>>(),
    })
}

fn names(kinds: &[RecordKind]) -> String {
    kinds
        .iter()
        .map(|kind| kind.name())
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::tests::Machine,
        company::{
            select::Named,
            tests::{alias, connection},
        },
        http::{Reply, tests::reply},
    };
    use std::path::PathBuf;

    fn manifest(machine: &Machine) -> Value {
        serde_json::from_str(&machine.files.text("books/manifest.json")).unwrap()
    }

    fn found(entity: &str, ids: &[&str]) -> Reply {
        let records: Vec<_> = ids.iter().map(|id| json!({"Id": id})).collect();
        reply(200, &json!({"QueryResponse": {entity: records}}))
    }

    fn counted(count: usize) -> Reply {
        reply(200, &json!({"QueryResponse": {"totalCount": count}}))
    }

    async fn run(machine: &Machine, only: &[RecordKind], dates: Filter) -> Result<String> {
        let app = machine.app();
        let connection = app.connection(&alias("acme")).unwrap().unwrap();
        let session = Session::new(&app, alias("acme"), Named::Flag, connection);
        let request = Request { only, dates };
        export(&app, &session, Path::new("books"), &request).await
    }

    fn machine(replies: impl IntoIterator<Item = Reply>) -> Machine {
        let machine = Machine::set_up().with_company("acme", &connection("123"));
        machine.accounting.push(replies);
        machine
    }

    #[tokio::test]
    async fn each_kind_becomes_a_file_and_the_manifest_records_the_counts() {
        let machine = machine([
            found("Customer", &["1", "2"]),
            counted(2),
            found("Invoice", &[]),
            counted(0),
        ]);
        let dates = Filter {
            since: Some("2026-01-01".parse().unwrap()),
            ..Filter::default()
        };
        let only = [RecordKind::Invoice, RecordKind::Customer];
        let output = run(&machine, &only, dates).await.unwrap();
        assert!(output.contains("2 records of 2 kinds"), "{output}");
        assert_eq!(
            machine.files.text("books/customer.jsonl"),
            "{\"Id\":\"1\"}\n{\"Id\":\"2\"}\n"
        );
        assert_eq!(machine.files.text("books/invoice.jsonl"), "");
        let manifest = manifest(&machine);
        assert_eq!(manifest["company"], "acme");
        assert_eq!(manifest["environment"], "sandbox");
        assert_eq!(manifest["started_at"], "1970-01-01T00:16:40Z");
        assert_eq!(manifest["complete"], true);
        assert_eq!(manifest["filters"]["transactions_since"], "2026-01-01");
        assert_eq!(manifest["kinds"]["customer"]["written"], 2);
        // The dates narrow transactions, and inactive customers are included.
        let statements: Vec<_> = machine
            .accounting
            .requests
            .borrow()
            .iter()
            .map(|r| r.url().query_pairs().next().unwrap().1.into_owned())
            .collect();
        assert!(statements[1].ends_with("FROM Customer WHERE Active IN (true, false)"));
        assert!(statements[3].ends_with("FROM Invoice WHERE TxnDate >= '2026-01-01'"));
    }

    #[tokio::test]
    async fn a_count_that_differs_fails_and_names_the_kind() {
        let machine = machine([
            found("Bill", &["1"]),
            counted(2),
            found("Vendor", &["1"]),
            counted(1),
        ]);
        let only = [RecordKind::Bill, RecordKind::Vendor];
        let error = run(&machine, &only, Filter::default())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("bill: wrote 1 but QuickBooks counts 2"),
            "{error}"
        );
        assert!(!error.contains("vendor:"), "{error}");
        let manifest = manifest(&machine);
        assert_eq!(manifest["complete"], false);
        assert_eq!(manifest["kinds"]["vendor"]["written"], 1);
    }

    #[tokio::test]
    async fn a_refused_kind_is_reported_and_the_rest_continues() {
        let refusal = json!({"Fault": {"Error": [{"Message": "Not available", "code": "5020"}]}});
        let machine = machine([reply(400, &refusal), found("Term", &["1"]), counted(1)]);
        let only = [RecordKind::Class, RecordKind::Term];
        let error = run(&machine, &only, Filter::default())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("5020 Not available"), "{error}");
        assert_eq!(manifest(&machine)["kinds"]["term"]["written"], 1);
    }

    #[tokio::test]
    async fn lost_access_stops_the_export_and_names_what_was_not_read() {
        let machine = machine([reply(403, &json!({}))]);
        let only = [RecordKind::Class, RecordKind::Term, RecordKind::Vendor];
        let error = run(&machine, &only, Filter::default())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("not read: term, vendor"), "{error}");
        assert_eq!(manifest(&machine)["not_read"], json!(["term", "vendor"]));
    }

    #[tokio::test]
    async fn personal_kinds_are_left_out_and_the_output_says_so() {
        assert_eq!(selection(&[]).len(), RecordKind::all().len() - 2);
        assert_eq!(selection(&PERSONAL), PERSONAL);
        let replies = selection(&[]).into_iter().flat_map(|kind| {
            let read = match kind {
                RecordKind::CompanyInfo => {
                    return vec![reply(200, &json!({"CompanyInfo": {"Id": "1"}}))];
                }
                RecordKind::Preferences => return vec![found("Preferences", &["1"])],
                _ => found(kind.entity(), &["1"]),
            };
            vec![read, counted(1)]
        });
        let machine = machine(replies);
        let output = run(&machine, &[], Filter::default()).await.unwrap();
        assert!(
            output.contains("Left out: employee, time-activity"),
            "{output}"
        );
        let manifest = manifest(&machine);
        assert_eq!(
            manifest["not_requested"],
            json!(["employee", "time-activity"])
        );
        let employees = PathBuf::from("/work/books/employee.jsonl");
        assert!(!machine.files.files.borrow().contains_key(&employees));
    }

    #[tokio::test]
    async fn a_folder_with_something_in_it_is_refused_before_any_request() {
        let machine = machine([]);
        let taken = PathBuf::from("/work/books/notes.txt");
        machine.files.files.borrow_mut().insert(taken, Vec::new());
        assert!(run(&machine, &[], Filter::default()).await.is_err());
        assert!(machine.accounting.sent().is_empty());
        assert_eq!(machine.files.files.borrow().len(), 1);
    }
}
