//! The command line. Doc comments here are the `--help` text, where `[Mutates]`
//! marks a command that changes something and is not a link.
#![allow(rustdoc::broken_intra_doc_links)]

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

use crate::{
    company::Alias,
    config::QboEnvironment,
    qbo::{
        date::Date,
        permit::Grant,
        records::RecordKind,
        reports::{Basis, Report},
        sales::Kind,
    },
};

/// Read QuickBooks Online companies, and plan and create sales documents.
#[derive(Debug, Parser)]
#[command(
    name = "qbo",
    version,
    after_help = "\
Every company starts read-only. Commands marked [Mutates] change something; those \
marked [Mutates with --apply] show a plan until you add --apply.

Without --company or QBO_COMPANY, the only connected company is used. With several, a command \
that needs one fails and lists them. A write accepts only the --company flag.

The records of a production company are never printed. Commands that read them write to a \
private file with --output FILE, and `qbo export DIR` writes to a folder. Records of a sandbox \
company, which are test data, are printed.

Examples:
  qbo setup --broker-url https://qbo-auth.mojility.ca
  qbo company invite acme --environment production
  qbo records list invoice --since 2026-01-01 --output ~/acme-invoices.txt --company acme
  qbo export ~/acme-2026-q1 --since 2026-01-01 --until 2026-03-31 --company acme
  qbo report run profit-and-loss --from 2026-01-01 --to 2026-03-31 --company acme-sandbox

Support: info@mojility.ca"
)]
pub struct Cli {
    /// Company to read or write, as named by `qbo company list` [env: QBO_COMPANY]
    #[arg(long, global = true, value_name = "NAME")]
    pub company: Option<Alias>,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// [Mutates] Give this machine an operator key for the auth broker
    Setup(SetupArgs),
    /// Connect companies and control what may be written to each
    #[command(subcommand)]
    Company(CompanyCommand),
    /// List and show records in a company's books
    #[command(subcommand)]
    Records(RecordsCommand),
    /// Run QuickBooks' own reports, such as profit-and-loss
    #[command(subcommand)]
    Report(ReportCommand),
    /// Run one SELECT statement and print or write the result as JSON
    #[command(after_help = "\
QuickBooks returns 100 records unless the statement has MAXRESULTS, and never more than 1000. \
`qbo records list KIND --all` reads all of them.

Examples:
  qbo query \"SELECT Id, DisplayName FROM Customer WHERE Balance > '0' MAXRESULTS 1000\"
  qbo query \"SELECT * FROM TaxAgency\" --output ~/acme-agencies.json --company acme")]
    Query {
        /// The statement, in Intuit's query language
        statement: String,
        #[command(flatten)]
        output: OutputArgs,
    },
    /// Copy a company's records to private local files, one JSON record per line
    #[command(after_help = "\
Reads QuickBooks and writes files here; nothing in QuickBooks changes. The folder gets one \
.jsonl file per kind and manifest.json. The command fails, naming the kind, when a file has \
fewer or more records than QuickBooks counts. Only counts are printed. For a production company \
the folder must be outside any Git repository.

Employees and time activities are left out unless --only names them. The files hold a \
company's books in plain text, so delete them when they are no longer needed.

Examples:
  qbo export ~/acme-2026-q1 --since 2026-01-01 --until 2026-03-31 --company acme
  qbo export ~/acme-parties --only customer,vendor --company acme")]
    Export {
        /// New or empty folder to write to
        #[arg(value_name = "DIR")]
        directory: PathBuf,
        /// Export only these kinds, from `qbo records kinds`
        #[arg(
            long,
            value_enum,
            value_name = "KIND,...",
            value_delimiter = ',',
            hide_possible_values = true
        )]
        only: Vec<RecordKind>,
        #[command(flatten)]
        dates: DateArgs,
    },
    /// Plan, review and execute estimates and invoices
    #[command(subcommand)]
    Document(DocumentCommand),
}

#[derive(Debug, Args)]
#[command(after_help = "\
The key stays in the platform secret store. Only its SHA-256 fingerprint is printed. \
Running setup again keeps the key and prints the fingerprint again.

Examples:
  qbo setup --broker-url https://qbo-auth.mojility.ca
  qbo setup --rotate")]
pub struct SetupArgs {
    /// HTTPS address of the auth broker. Needed the first time only
    #[arg(long, value_name = "URL")]
    pub broker_url: Option<String>,
    /// Replace the operator key. The broker refuses this machine until the new
    /// fingerprint is deployed
    #[arg(long)]
    pub rotate: bool,
}

#[derive(Debug, Subcommand)]
#[command(after_help = "\
Examples:
  qbo company connect acme-sandbox --environment sandbox
  qbo company invite acme --environment production
  qbo company connect acme
  qbo company allow acme-sandbox create-estimate --apply")]
pub enum CompanyCommand {
    /// [Mutates] Connect a company here, or collect an invitation the client approved
    #[command(after_help = "\
With an invitation pending for NAME, this asks the broker once and stores the connection if \
the client has approved. Otherwise it opens Intuit's page and waits, and needs --environment.

Examples:
  qbo company connect acme-sandbox --environment sandbox
  qbo company connect acme")]
    Connect {
        /// Short name for the company: lowercase letters, digits and hyphens
        name: Alias,
        /// Which kind of company to connect
        #[arg(long, value_enum)]
        environment: Option<QboEnvironment>,
        /// Print Intuit's address without opening a browser
        #[arg(long)]
        no_open_browser: bool,
    },
    /// [Mutates] Create a link that a client uses to approve the connection
    #[command(after_help = "\
The link works for 7 days. Send it yourself; this command contacts nobody. While a link is \
pending, this prints the same one again.

Example:
  qbo company invite acme --environment production")]
    Invite {
        /// Short name for the company: lowercase letters, digits and hyphens
        name: Alias,
        /// Which kind of company the client will connect
        #[arg(long, value_enum)]
        environment: QboEnvironment,
    },
    /// List companies with their environment, access and status, without using the network
    #[command(after_help = "Examples:\n  qbo company list\n  qbo company list --json")]
    List {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Show one company and check its connection by reading its details in QuickBooks
    #[command(after_help = "\
The details of a production company are read but not printed. The output has a command that \
writes them to a file, so that a person can confirm that it is the right company.

Example:
  qbo company show acme")]
    Show {
        /// The company, as named by `qbo company list`
        name: Alias,
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// [Mutates with --apply] Revoke Intuit's authorization, then forget the company
    #[command(after_help = "\
The credentials stay on this machine unless the revocation is confirmed.

Example:
  qbo company disconnect acme --apply")]
    Disconnect {
        /// The company, as named by `qbo company list`
        name: Alias,
        /// Revoke and remove, instead of showing what would happen
        #[arg(long)]
        apply: bool,
    },
    /// [Mutates with --apply] Forget a company or invitation here, without revoking access
    #[command(after_help = "\
Intuit's authorization stays in place. Use `disconnect` to end it.

Example:
  qbo company remove acme --apply")]
    Remove {
        /// The company, as named by `qbo company list`
        name: Alias,
        /// Remove, instead of showing what would happen
        #[arg(long)]
        apply: bool,
    },
    /// [Mutates with --apply] Let one or more kinds of write be made to a sandbox company
    #[command(after_help = "\
With --apply, a person must type the company's name at a terminal. No flag skips that: an AI \
agent uses this tool, and it must not be able to widen its own permission. Production writes \
stay disabled in this release.

Example:
  qbo company allow acme-sandbox create-estimate send-estimate --apply")]
    Allow(GrantArgs),
    /// [Mutates with --apply] Take back kinds of write
    #[command(after_help = "Example:\n  qbo company disallow acme-sandbox send-estimate --apply")]
    Disallow(GrantArgs),
}

#[derive(Debug, Args)]
pub struct GrantArgs {
    /// The company, as named by `qbo company list`
    pub name: Alias,
    /// One or more kinds of write
    #[arg(value_enum, required = true, value_name = "KIND")]
    pub kinds: Vec<Grant>,
    /// Make the change, instead of showing it
    #[arg(long)]
    pub apply: bool,
}

#[derive(Debug, Subcommand)]
#[command(after_help = "\
These commands only read. For a production company, `list` and `show` need --output.

Examples:
  qbo records kinds
  qbo records list invoice --since 2026-01-01 --until 2026-03-31
  qbo records list customer --all --json --output ~/acme-customers.json --company acme
  qbo records show bill 145")]
pub enum RecordsCommand {
    /// List records of one kind
    #[command(after_help = "\
Examples:
  qbo records list invoice --since 2026-01-01
  qbo records list account --include-inactive --all
  qbo records list customer --all --json --output ~/acme-customers.json --company acme")]
    List {
        /// Kind of record, from `qbo records kinds`
        #[arg(value_enum, value_name = "KIND", hide_possible_values = true)]
        kind: RecordKind,
        /// The most records to read
        #[arg(long, default_value_t = 100, value_parser = at_least_one)]
        limit: usize,
        /// Read every matching record
        #[arg(long, conflicts_with = "limit")]
        all: bool,
        #[command(flatten)]
        dates: DateArgs,
        /// Include accounts, customers and other list records that were made inactive
        #[arg(long)]
        include_inactive: bool,
        /// Give the QuickBooks records as JSON
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        output: OutputArgs,
    },
    /// Show one record in full
    #[command(after_help = "\
Examples:
  qbo records show bill 145
  qbo records show preferences
  qbo records show company-info --output ~/acme-company.txt --company acme")]
    Show {
        /// Kind of record, from `qbo records kinds`
        #[arg(value_enum, value_name = "KIND", hide_possible_values = true)]
        kind: RecordKind,
        /// QuickBooks ID. Not needed for company-info and preferences
        id: Option<String>,
        /// Give the QuickBooks record as JSON
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        output: OutputArgs,
    },
    /// List the kinds of record and the filters each accepts, without using the network
    Kinds,
}

#[derive(Debug, Subcommand)]
#[command(after_help = "\
These commands only read. For a production company, `run` needs --output.

Examples:
  qbo report list
  qbo report run balance-sheet --from 2026-01-01 --to 2026-03-31 --basis cash
  qbo report run aged-receivables --to 2026-03-31")]
pub enum ReportCommand {
    /// List the reports and the options each accepts, without using the network
    List,
    /// Run one report and print or write it as an indented table
    #[command(after_help = "\
Without dates QuickBooks chooses the period, and the first line of the report says which. \
Intuit advises a period of six months at most for one report.

Examples:
  qbo report run profit-and-loss --from 2026-01-01 --to 2026-03-31
  qbo report run aged-payables --to 2026-03-31 --json
  qbo report run balance-sheet --output ~/acme-balance.txt --company acme")]
    Run {
        /// Report, from `qbo report list`
        #[arg(value_enum, value_name = "NAME", hide_possible_values = true)]
        report: Report,
        /// First day of the period
        #[arg(long, value_name = "YYYY-MM-DD")]
        from: Option<Date>,
        /// Last day of the period, or the day of a balance
        #[arg(long, value_name = "YYYY-MM-DD")]
        to: Option<Date>,
        /// Accounting basis. The company's own setting applies without it
        #[arg(long, value_enum)]
        basis: Option<Basis>,
        /// QuickBooks ID of the tax agency, for tax-summary only
        #[arg(long, value_name = "ID")]
        tax_agency: Option<String>,
        /// Give the QuickBooks report as JSON
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        output: OutputArgs,
    },
}

#[derive(Debug, Args)]
pub struct DateArgs {
    /// Only transactions dated on or after this day
    #[arg(long, value_name = "YYYY-MM-DD")]
    pub since: Option<Date>,
    /// Only transactions dated on or before this day
    #[arg(long, value_name = "YYYY-MM-DD")]
    pub until: Option<Date>,
}

#[derive(Debug, Args)]
pub struct OutputArgs {
    /// Write the result to this new private file instead of printing it. A
    /// production company needs this, and a file outside any Git repository
    #[arg(long, value_name = "FILE")]
    pub output: Option<PathBuf>,
}

fn at_least_one(value: &str) -> Result<usize, String> {
    match value.parse() {
        Ok(number) if number > 0 => Ok(number),
        _ => Err("expected a whole number of 1 or more".into()),
    }
}

#[derive(Debug, Subcommand)]
#[command(after_help = "\
These commands work with sandbox companies only in this release. Planning only reads. Creating \
and sending are separate proposals, each executed by its own digest.

Examples:
  qbo document plan estimate service.json --company acme-sandbox
  qbo document execute DIGEST
  qbo document execute DIGEST --company acme-sandbox --apply
  qbo document plan-send estimate 145 --recipient ap@example.com --company acme-sandbox")]
pub enum DocumentCommand {
    /// Prepare a new estimate or invoice from a JSON file and save the proposal
    #[command(after_help = "Example:\n  qbo document plan estimate service.json")]
    Plan {
        #[arg(value_enum)]
        kind: Kind,
        /// The sale, in the format that the documentation describes
        file: PathBuf,
    },
    /// Prepare the sending of a document that this tool created
    #[command(
        after_help = "Example:\n  qbo document plan-send estimate 145 --recipient ap@example.com"
    )]
    PlanSend {
        #[arg(value_enum)]
        kind: Kind,
        /// QuickBooks ID of the document
        id: String,
        /// The one address that QuickBooks will email
        #[arg(long, value_name = "EMAIL")]
        recipient: String,
    },
    /// [Mutates with --apply] Show a saved proposal, or execute exactly that proposal
    #[command(after_help = "\
Without --apply this shows the whole proposal and what has happened to it, and sends nothing. \
With --apply it needs --company on the command line and a permission from `qbo company allow`.

Examples:
  qbo document execute DIGEST
  qbo document execute DIGEST --company acme-sandbox --apply")]
    Execute {
        /// The proposal's digest, as `plan` printed it
        digest: String,
        /// Create or send the document in QuickBooks
        #[arg(long)]
        apply: bool,
    },
    /// Record an unknown outcome by reading one document; never repeats a write
    #[command(after_help = "Example:\n  qbo document reconcile DIGEST --id 145")]
    Reconcile {
        /// The proposal's digest, as `plan` printed it
        digest: String,
        /// QuickBooks ID of the document that you found
        #[arg(long)]
        id: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn the_command_line_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn commands_that_could_surprise_are_not_accepted() {
        for args in [
            "qbo document execute digest --yes",
            "qbo document approve digest",
            "qbo document plan-send invoice 90",
            "qbo document reconcile digest",
            "qbo company allow acme",
            "qbo company allow acme create-estimate --yes",
            "qbo company allow acme everything",
            "qbo company invite acme",
            "qbo company connect Acme --environment sandbox",
            "qbo auth login",
            "qbo records list invoice --all --limit 5",
            "qbo records list invoice --limit 0",
            "qbo records list invoice --since 2026-02-30",
            "qbo records list ledger",
        ] {
            assert!(
                Cli::try_parse_from(args.split(' ')).is_err(),
                "accepted: {args}"
            );
        }
    }

    #[test]
    fn the_company_can_be_named_before_or_after_the_command() {
        for args in [
            "qbo --company acme document execute digest --apply",
            "qbo document execute digest --apply --company acme",
        ] {
            let cli = Cli::try_parse_from(args.split(' ')).unwrap();
            assert_eq!(cli.company.unwrap().as_str(), "acme");
        }
    }
}
