//! Turns a parsed command line into the text for stdout.
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use serde::Serialize;

use crate::{
    app::App,
    cli::{
        Cli, Command, CompanyCommand, DateArgs, DocumentCommand, OutputArgs, RecordsCommand,
        ReportCommand,
    },
    company::{Alias, connect, manage, select::select},
    config::QboEnvironment,
    qbo::{
        contents::{Contents, Destination},
        documents, export,
        records::{self, Filter},
        reports,
        sales::{
            Sale,
            journal::{Journal, RecordFiles},
            sandbox_only,
        },
    },
    session::Session,
    setup::{self, Setup},
};

pub struct Paths {
    pub journal: PathBuf,
}

pub async fn run(
    app: &App<'_>,
    cli: Cli,
    company_variable: Option<&str>,
    paths: &Paths,
) -> Result<String> {
    let flag = cli.company;
    let choose = || choose(app, flag.as_ref(), company_variable);
    match cli.command {
        Command::Setup(args) => {
            ensure_no_company_flag(flag.as_ref())?;
            setup::run(
                app,
                Setup {
                    broker_url: args.broker_url,
                    rotate: args.rotate,
                },
                setup::new_operator_key,
            )
        }
        Command::Company(command) => {
            ensure_no_company_flag(flag.as_ref())?;
            company(app, command).await
        }
        Command::Records(command) => match command {
            RecordsCommand::Kinds => Ok(records::kinds()),
            RecordsCommand::List {
                kind,
                limit,
                all,
                dates,
                include_inactive,
                json,
                output,
            } => {
                let filter = Filter {
                    include_inactive,
                    ..filter(dates)
                };
                let limit = if all { usize::MAX } else { limit };
                let session = choose()?;
                let destination = settle(app, &session, &output)?;
                let (found, more) = records::list(&session.reader(), kind, &filter, limit).await?;
                if more {
                    app.console.notice(&format!(
                        "Showing the first {limit}; there are more. Use --limit or --all."
                    ));
                }
                let read = found.count(Vec::len);
                if all {
                    let expected = records::count(&session.reader(), kind, &filter).await?;
                    if read != expected {
                        app.console.notice(&format!(
                            "Warning: QuickBooks sent {read} {} records but counts {expected}. \
                             The books may have changed while they were read; run this again.",
                            kind.name()
                        ));
                    }
                }
                let text = rendered(found, json, |found| records::table(kind, found))?;
                let plural = if read == 1 { "" } else { "s" };
                destination.deliver(text, &format!("{read} {} record{plural}", kind.name()))
            }
            RecordsCommand::Show {
                kind,
                id,
                json,
                output,
            } => {
                let session = choose()?;
                let destination = settle(app, &session, &output)?;
                let record = records::show(&session.reader(), kind, id.as_deref()).await?;
                let text = rendered(record, json, records::outline)?;
                destination.deliver(text, &format!("the {} record", kind.name()))
            }
        },
        Command::Report(ReportCommand::List) => Ok(reports::list()),
        Command::Report(ReportCommand::Run {
            report,
            from,
            to,
            basis,
            tax_agency,
            json,
            output,
        }) => {
            let options = reports::Options {
                from,
                to,
                basis,
                tax_agency,
            };
            let session = choose()?;
            let destination = settle(app, &session, &output)?;
            let result = reports::run(&session.reader(), report, &options).await?;
            let text = rendered(result, json, reports::render)?;
            destination.deliver(text, &format!("the {} report", report.name()))
        }
        Command::Query { statement, output } => {
            let statement = records::single_select(&statement)?;
            let session = choose()?;
            let destination = settle(app, &session, &output)?;
            let response = session.reader().query(statement).await?;
            let read = response.count(|response| {
                let read = response.get("maxResults").and_then(records::whole_number);
                read.unwrap_or(0)
            });
            let limited = statement.to_ascii_uppercase().contains("MAXRESULTS");
            if !limited && read == 100 {
                app.console.notice(
                    "QuickBooks returns 100 records unless told otherwise, so there may be more. \
                     Add MAXRESULTS 1000.",
                );
            }
            destination.deliver(
                rendered(response, true, |_| String::new())?,
                "the query result",
            )
        }
        Command::Export {
            directory,
            only,
            dates,
        } => {
            let request = export::Request {
                only: &only,
                dates: filter(dates),
            };
            let report = export::export(app, &choose()?, &directory, &request).await?;
            Ok(format!("{report}\nFolder: {}", directory.display()))
        }
        Command::Document(command) => {
            // The journal opens only for work on a sandbox company.
            let open = |environment| {
                sandbox_only(environment)?;
                RecordFiles::open(&paths.journal)
            };
            if let DocumentCommand::Execute {
                digest,
                apply: false,
            } = command
            {
                // Without --company the proposal names the company, and the
                // journal refuses one that is for production.
                let config = app.config.load()?;
                let named = flag.as_ref().and_then(|name| config.companies.get(name));
                let files = open(named.map_or(QboEnvironment::Sandbox, |r| r.environment))?;
                return documents::preview(app, &Journal::new(&files), &digest, flag.as_ref());
            }
            let session = choose()?;
            let files = open(session.reader().environment())?;
            let journal = Journal::new(&files);
            match command {
                DocumentCommand::Plan { kind, file } => {
                    let sale: Sale = std::fs::read(&file)
                        .map_err(anyhow::Error::from)
                        .and_then(|bytes| Ok(serde_json::from_slice(&bytes)?))
                        .with_context(|| format!("cannot use {}", file.display()))?;
                    documents::plan(&session, &journal, kind, sale).await
                }
                DocumentCommand::PlanSend {
                    kind,
                    id,
                    recipient,
                } => documents::plan_send(&session, &journal, kind, &id, &recipient).await,
                DocumentCommand::Execute { digest, .. } => {
                    documents::execute(&session, &journal, &digest).await
                }
                DocumentCommand::Reconcile { digest, id } => {
                    documents::reconcile(&session, &journal, &digest, &id).await
                }
            }
        }
    }
}

/// Decides where the answer goes, before anything is read for it.
fn settle<'a>(
    app: &'a App<'_>,
    session: &Session<'_>,
    output: &'a OutputArgs,
) -> Result<Destination<'a>> {
    let environment = session.reader().environment();
    Destination::settle(app.files, environment, output.output.as_deref())
}

fn rendered<T: Serialize>(
    contents: Contents<T>,
    json: bool,
    plain: impl FnOnce(&T) -> String,
) -> Result<Contents<String>> {
    contents.try_map(|contents| {
        if json {
            serde_json::to_string_pretty(&contents)
                .map_err(|_| "the answer could not be written as JSON")
        } else {
            Ok(plain(&contents))
        }
    })
}

async fn company(app: &App<'_>, command: CompanyCommand) -> Result<String> {
    match command {
        CompanyCommand::Connect {
            name,
            environment,
            no_open_browser,
        } => connect::connect(app, name, environment, !no_open_browser).await,
        CompanyCommand::Invite { name, environment } => {
            connect::invite(app, name, environment).await
        }
        CompanyCommand::List { json } => manage::list(app, json),
        CompanyCommand::Show { name, json } => manage::show(app, name, json).await,
        CompanyCommand::Disconnect { name, apply } => manage::disconnect(app, name, apply).await,
        CompanyCommand::Remove { name, apply } => manage::remove(app, &name, apply),
        CompanyCommand::Allow(args) => manage::allow(app, &args.name, &args.kinds, args.apply),
        CompanyCommand::Disallow(args) => {
            manage::disallow(app, &args.name, &args.kinds, args.apply)
        }
    }
}

fn filter(dates: DateArgs) -> Filter {
    Filter {
        since: dates.since,
        until: dates.until,
        include_inactive: false,
    }
}

/// Settles on one company and says which, before any request.
fn choose<'a>(
    app: &'a App<'a>,
    flag: Option<&Alias>,
    variable: Option<&str>,
) -> Result<Session<'a>> {
    let config = app.config.load()?;
    let selection = select(flag, variable, &config)?;
    let connection = app.connected(&selection.alias, &config.companies[&selection.alias])?;
    let session = Session::new(app, selection.alias, selection.named, connection);
    session.announce();
    Ok(session)
}

fn ensure_no_company_flag(flag: Option<&Alias>) -> Result<()> {
    ensure!(
        flag.is_none(),
        "--company does not apply here. The `qbo company` commands take the name directly, \
         as in `qbo company show acme`"
    );
    Ok(())
}

#[cfg(test)]
mod privacy;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app::tests::Machine, company::tests::connection, http::tests::reply};
    use clap::Parser;
    use serde_json::json;

    async fn qbo(machine: &Machine, variable: Option<&str>, line: &str) -> Result<String> {
        let paths = Paths {
            journal: "/nonexistent/qbo-sales".into(),
        };
        let cli = Cli::try_parse_from(line.split(' ')).unwrap();
        run(&machine.app(), cli, variable, &paths).await
    }

    fn two_companies() -> Machine {
        Machine::set_up()
            .with_company("acme", &connection("123"))
            .with_company("other", &connection("456"))
    }

    #[tokio::test]
    async fn a_data_command_says_which_company_it_reads() {
        let customer = reply(
            200,
            &json!({"QueryResponse": {"Customer": [{"Id": "1", "DisplayName": "Example Bakery"}]}}),
        );
        let machine = two_companies();
        machine.accounting.push([customer]);
        let output = qbo(&machine, Some("other"), "qbo records list customer")
            .await
            .unwrap();
        assert!(output.contains("Example Bakery"), "{output}");
        assert_eq!(machine.notices(), "Company: other (sandbox, read-only)");
        assert_eq!(
            machine.accounting.sent(),
            [("GET".into(), "/v3/company/456/query".into())]
        );
    }

    #[tokio::test]
    async fn with_several_companies_nothing_is_read_until_one_is_named() {
        let machine = two_companies();
        for line in ["qbo records list customer", "qbo query SELECT"] {
            let error = qbo(&machine, None, line).await.unwrap_err().to_string();
            assert!(error.contains("acme, other"), "{error}");
        }
        assert!(machine.accounting.sent().is_empty());
    }

    #[tokio::test]
    async fn reading_everything_is_checked_against_the_count() {
        for (count, warns) in [(1, false), (2, true)] {
            let machine = Machine::set_up().with_company("acme", &connection("123"));
            machine.accounting.push([
                reply(200, &json!({"QueryResponse": {"Item": [{"Id": "1"}]}})),
                reply(200, &json!({"QueryResponse": {"totalCount": count}})),
            ]);
            qbo(&machine, None, "qbo records list item --all --json")
                .await
                .unwrap();
            assert_eq!(machine.notices().contains("Warning"), warns);
        }
    }

    #[tokio::test]
    async fn the_company_flag_is_not_silently_ignored() {
        let machine = two_companies();
        assert!(
            qbo(&machine, None, "qbo company list --company acme")
                .await
                .is_err()
        );
    }
}
