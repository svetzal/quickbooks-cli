//! QuickBooks' own reports. Each entry lists only what Intuit documents for
//! that report, and a flag that a report does not support is refused rather
//! than sent and ignored.
use anyhow::{Context, Result, ensure};
use clap::ValueEnum;
use serde_json::Value;

use super::{
    api::{Reader, printable},
    contents::Contents,
    date::Date,
};
use crate::table::Table;

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum Report {
    ProfitAndLoss,
    BalanceSheet,
    TrialBalance,
    GeneralLedger,
    CashFlow,
    AgedReceivables,
    AgedReceivableDetail,
    AgedPayables,
    AgedPayableDetail,
    CustomerBalance,
    VendorBalance,
    TransactionList,
    SalesByCustomer,
    SalesByItem,
    ExpensesByVendor,
    TaxSummary,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Period {
    Range,
    /// Balances on one day.
    Day,
}

use Period::{Day, Range};

struct Facts {
    endpoint: &'static str,
    period: Period,
    basis: bool,
    about: &'static str,
}

impl Report {
    pub fn name(self) -> String {
        self.to_possible_value()
            .expect("no variant is hidden")
            .get_name()
            .to_owned()
    }

    fn facts(self) -> Facts {
        let (endpoint, period, basis, about) = match self {
            Self::ProfitAndLoss => ("ProfitAndLoss", Range, true, "Income and expenses"),
            Self::BalanceSheet => (
                "BalanceSheet",
                Range,
                true,
                "Assets, liabilities and equity at the end of the period",
            ),
            Self::TrialBalance => (
                "TrialBalance",
                Range,
                true,
                "Debit and credit totals per account",
            ),
            Self::GeneralLedger => (
                "GeneralLedger",
                Range,
                true,
                "Every posting, grouped by account",
            ),
            Self::CashFlow => ("CashFlow", Range, false, "Cash in and out"),
            Self::AgedReceivables => ("AgedReceivables", Day, false, "What customers owe, by age"),
            Self::AgedReceivableDetail => (
                "AgedReceivableDetail",
                Day,
                false,
                "Unpaid customer documents, by age",
            ),
            Self::AgedPayables => (
                "AgedPayables",
                Day,
                false,
                "What is owed to vendors, by age",
            ),
            Self::AgedPayableDetail => (
                "AgedPayableDetail",
                Day,
                true,
                "Unpaid vendor bills, by age",
            ),
            Self::CustomerBalance => ("CustomerBalance", Day, true, "Balance per customer"),
            Self::VendorBalance => ("VendorBalance", Day, true, "Balance per vendor"),
            Self::TransactionList => (
                "TransactionList",
                Range,
                false,
                "Transactions in the period",
            ),
            Self::SalesByCustomer => ("CustomerSales", Range, true, "Sales per customer"),
            Self::SalesByItem => ("ItemSales", Range, true, "Sales per product or service"),
            Self::ExpensesByVendor => ("VendorExpenses", Range, true, "Expenses per vendor"),
            Self::TaxSummary => (
                "TaxSummary",
                Range,
                true,
                "Sales tax for one agency, outside the US. Needs --tax-agency",
            ),
        };
        Facts {
            endpoint,
            period,
            basis,
            about,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum Basis {
    Cash,
    Accrual,
}

#[derive(Default)]
pub struct Options {
    pub from: Option<Date>,
    pub to: Option<Date>,
    pub basis: Option<Basis>,
    pub tax_agency: Option<String>,
}

pub fn list() -> String {
    let mut table = Table::new(&["Report", "Dates", "--basis", "Contents"]);
    for report in Report::value_variants() {
        let facts = report.facts();
        table.row(vec![
            report.name(),
            match facts.period {
                Range => "--from and --to",
                Day => "--to",
            }
            .into(),
            if facts.basis { "yes" } else { "" }.into(),
            facts.about.into(),
        ]);
    }
    table.to_string()
}

pub async fn run(
    reader: &Reader<'_>,
    report: Report,
    options: &Options,
) -> Result<Contents<Value>> {
    let parameters = parameters(report, options)?;
    let parameters: Vec<_> = parameters.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let facts = report.facts();
    reader
        .get(&format!("reports/{}", facts.endpoint), &parameters)
        .await
        .and_then(|answer| {
            answer.try_map(|body| {
                if body["Header"].is_object() && body["Columns"].is_object() {
                    Ok(body)
                } else {
                    Err("QuickBooks sent an answer that is not a report")
                }
            })
        })
        .with_context(|| format!("could not run {}", report.name()))
}

fn parameters(report: Report, options: &Options) -> Result<Vec<(&'static str, String)>> {
    let (name, facts) = (report.name(), report.facts());
    let mut parameters = Vec::new();
    match (facts.period, &options.from, &options.to) {
        (_, None, None) => {}
        (Range, Some(from), Some(to)) => {
            ensure!(from <= to, "--from {from} is after --to {to}");
            parameters.push(("start_date", from.to_string()));
            parameters.push(("end_date", to.to_string()));
        }
        (Day, None, Some(to)) => parameters.push(("report_date", to.to_string())),
        (Range, ..) => anyhow::bail!(
            "{name} covers a period, so give both --from and --to. Without either, QuickBooks \
             chooses the period and the report says which"
        ),
        (Day, ..) => {
            anyhow::bail!("{name} shows balances on one day, so give --to without --from")
        }
    }
    if let Some(basis) = options.basis {
        ensure!(
            facts.basis,
            "{name} has no choice of basis, so --basis does not apply"
        );
        let basis = match basis {
            Basis::Cash => "Cash",
            Basis::Accrual => "Accrual",
        };
        parameters.push(("accounting_method", basis.into()));
    }
    match (&options.tax_agency, report) {
        (Some(agency), Report::TaxSummary) => {
            ensure!(
                (1..=40).contains(&agency.len()) && agency.bytes().all(|b| b.is_ascii_digit()),
                "--tax-agency takes the agency's numeric QuickBooks ID"
            );
            parameters.push(("agency_id", agency.clone()));
        }
        (None, Report::TaxSummary) => anyhow::bail!(
            "tax-summary needs --tax-agency ID. `qbo query 'SELECT * FROM TaxAgency'` lists them"
        ),
        (Some(_), _) => anyhow::bail!("--tax-agency applies to tax-summary only"),
        (None, _) => {}
    }
    Ok(parameters)
}

/// The report as aligned text, with each level of rows indented under its heading.
pub fn render(report: &Value) -> String {
    let columns: Vec<_> = report["Columns"]["Column"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    let mut lines = vec![
        columns
            .iter()
            .map(|column| words(&column["ColTitle"]))
            .collect::<Vec<_>>(),
    ];
    collect(&report["Rows"], 0, &mut lines);
    let heading = heading(&report["Header"]);
    if lines.len() == 1 {
        return format!("{heading}\n\nNothing to report.");
    }
    let count = lines.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<_> = (0..count)
        .map(|index| {
            lines
                .iter()
                .filter_map(|line| line.get(index))
                .map(|cell| cell.chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    let money = |index: usize| {
        columns
            .get(index)
            .is_some_and(|column| column["ColType"] == "Money")
    };
    let mut text: Vec<String> = lines
        .iter()
        .map(|line| {
            let cells: Vec<_> = line
                .iter()
                .enumerate()
                .map(|(index, cell)| {
                    let width = widths[index];
                    if money(index) {
                        format!("{cell:>width$}")
                    } else {
                        format!("{cell:<width$}")
                    }
                })
                .collect();
            cells.join("  ").trim_end().to_owned()
        })
        .collect();
    let rule = widths.iter().sum::<usize>() + 2 * count.saturating_sub(1);
    text.insert(1, "-".repeat(rule));
    format!("{heading}\n\n{}", text.join("\n"))
}

fn heading(header: &Value) -> String {
    let name = words(&header["ReportName"]);
    let day = header["Option"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|option| option["Name"] == "report_date")
        .map(|option| format!("as of {}", words(&option["Value"])));
    let (start, end) = (words(&header["StartPeriod"]), words(&header["EndPeriod"]));
    let period = match (day, start.is_empty() || end.is_empty()) {
        (Some(day), _) => day,
        (None, false) => format!("{start} to {end}"),
        (None, true) => String::new(),
    };
    let basis = match words(&header["ReportBasis"]) {
        basis if basis.is_empty() => basis,
        basis => format!("{} basis", basis.to_lowercase()),
    };
    [name, period, basis, words(&header["Currency"])]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

fn collect(rows: &Value, depth: usize, lines: &mut Vec<Vec<String>>) {
    for row in rows["Row"].as_array().into_iter().flatten() {
        let headed = line(&row["Header"]["ColData"], depth, lines);
        line(&row["ColData"], depth, lines);
        collect(&row["Rows"], depth + usize::from(headed), lines);
        line(&row["Summary"]["ColData"], depth, lines);
    }
}

/// Adds one row of cells, and says whether there was one.
fn line(cells: &Value, depth: usize, lines: &mut Vec<Vec<String>>) -> bool {
    let Some(cells) = cells.as_array().filter(|cells| !cells.is_empty()) else {
        return false;
    };
    let mut line: Vec<_> = cells.iter().map(|cell| words(&cell["value"])).collect();
    line[0].insert_str(0, &"  ".repeat(depth));
    lines.push(line);
    true
}

fn words(value: &Value) -> String {
    value.as_str().map(printable).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        clock::tests::FakeClock,
        http::tests::{Fake, reply},
        qbo::api::tests::{FakeTokens, endpoint},
    };
    use serde_json::json;

    fn date(text: &str) -> Option<Date> {
        Some(text.parse().unwrap())
    }

    fn profit_and_loss() -> Value {
        json!({
            "Header": {"ReportName": "ProfitAndLoss", "ReportBasis": "Accrual",
                "StartPeriod": "2026-01-01", "EndPeriod": "2026-03-31", "Currency": "CAD"},
            "Columns": {"Column": [{"ColTitle": "", "ColType": "Account"},
                {"ColTitle": "Total", "ColType": "Money"}]},
            "Rows": {"Row": [
                {"type": "Section",
                    "Header": {"ColData": [{"value": "Income"}, {"value": ""}]},
                    "Rows": {"Row": [
                        {"type": "Section",
                            "Header": {"ColData": [{"value": "Services", "id": "45"}, {"value": ""}]},
                            "Rows": {"Row": [{"type": "Data",
                                "ColData": [{"value": "Repairs", "id": "46"}, {"value": "425.00"}]}]},
                            "Summary": {"ColData": [{"value": "Total Services"}, {"value": "425.00"}]}},
                        {"type": "Data",
                            "ColData": [{"value": "Discounts"}, {"value": "-100.00"}]}]},
                    "Summary": {"ColData": [{"value": "Total Income"}, {"value": "325.00"}]}},
                {"type": "Section", "group": "NetIncome",
                    "Summary": {"ColData": [{"value": "Net Income"}, {"value": "325.00"}]}}]},
        })
    }

    #[test]
    fn nested_rows_become_an_indented_table() {
        assert_eq!(
            render(&profit_and_loss()),
            "ProfitAndLoss, 2026-01-01 to 2026-03-31, accrual basis, CAD\n\
             \n\
             \x20                   Total\n\
             -------------------------\n\
             Income\n\
             \x20 Services\n\
             \x20   Repairs        425.00\n\
             \x20 Total Services   425.00\n\
             \x20 Discounts       -100.00\n\
             Total Income       325.00\n\
             Net Income         325.00"
        );
    }

    #[test]
    fn a_report_without_rows_says_so() {
        let report = json!({
            "Header": {"ReportName": "AgedPayables", "Currency": "CAD",
                "Option": [{"Name": "report_date", "Value": "2026-03-31"}]},
            "Columns": {"Column": []}, "Rows": {},
        });
        assert_eq!(
            render(&report),
            "AgedPayables, as of 2026-03-31, CAD\n\nNothing to report."
        );
    }

    #[tokio::test]
    async fn a_report_is_requested_with_only_what_it_supports() {
        let period = Options {
            from: date("2026-01-01"),
            to: date("2026-03-31"),
            basis: Some(Basis::Cash),
            tax_agency: None,
        };
        let day = Options {
            to: date("2026-03-31"),
            ..Options::default()
        };
        let fake = Fake::new([profit_and_loss(), profit_and_loss()].map(|body| reply(200, &body)));
        let (clock, tokens) = (FakeClock::at(0), FakeTokens::new(&["token"]));
        let reader = Reader::new(endpoint(&fake, &clock, &tokens));
        run(&reader, Report::SalesByCustomer, &period)
            .await
            .unwrap();
        run(&reader, Report::AgedReceivables, &day).await.unwrap();
        let base = "https://sandbox-quickbooks.api.intuit.com/v3/company/123/reports";
        let urls: Vec<_> = fake
            .requests
            .borrow()
            .iter()
            .map(|r| r.url().to_string())
            .collect();
        assert_eq!(
            urls,
            [
                format!(
                    "{base}/CustomerSales?start_date=2026-01-01&end_date=2026-03-31\
                     &accounting_method=Cash&minorversion=75"
                ),
                format!("{base}/AgedReceivables?report_date=2026-03-31&minorversion=75"),
            ]
        );
    }

    #[test]
    fn unsupported_choices_are_refused_with_a_reason() {
        let (from, to) = (date("2026-01-01"), date("2026-03-31"));
        let basis = Some(Basis::Cash);
        let agency = Some("1".to_owned());
        for (report, from, to, basis, tax_agency, reason) in [
            (
                Report::ProfitAndLoss,
                &from,
                &None,
                None,
                None,
                "both --from and --to",
            ),
            (Report::ProfitAndLoss, &to, &from, None, None, "is after"),
            (
                Report::AgedPayables,
                &from,
                &to,
                None,
                None,
                "--to without --from",
            ),
            (
                Report::CashFlow,
                &from,
                &to,
                basis,
                None,
                "--basis does not apply",
            ),
            (Report::TaxSummary, &from, &to, None, None, "FROM TaxAgency"),
            (
                Report::TrialBalance,
                &from,
                &to,
                None,
                agency,
                "tax-summary only",
            ),
        ] {
            let options = Options {
                from: from.clone(),
                to: to.clone(),
                basis,
                tax_agency,
            };
            let error = parameters(report, &options).unwrap_err().to_string();
            assert!(error.contains(reason), "{error}");
        }
    }
}
