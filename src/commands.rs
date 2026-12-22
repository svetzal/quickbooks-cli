//! Turns a parsed command line into the text for stdout.
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};

use crate::{
    app::App,
    cli::{Cli, Command, CompanyCommand, DocumentCommand},
    company::{Alias, connect, manage, select::select},
    qbo::{
        documents,
        sales::{
            Sale,
            journal::{Journal, RecordFiles},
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
        Command::Document(command) => {
            let files = RecordFiles::open(&paths.journal)?;
            let journal = Journal::new(&files);
            match command {
                DocumentCommand::Plan { kind, file } => {
                    let sale: Sale = std::fs::read(&file)
                        .map_err(anyhow::Error::from)
                        .and_then(|bytes| Ok(serde_json::from_slice(&bytes)?))
                        .with_context(|| format!("cannot use {}", file.display()))?;
                    documents::plan(&choose()?, &journal, kind, sale).await
                }
                DocumentCommand::PlanSend {
                    kind,
                    id,
                    recipient,
                } => documents::plan_send(&choose()?, &journal, kind, &id, &recipient).await,
                DocumentCommand::Execute {
                    digest,
                    apply: false,
                } => documents::preview(app, &journal, &digest, flag.as_ref()),
                DocumentCommand::Execute {
                    digest,
                    apply: true,
                } => documents::execute(&choose()?, &journal, &digest).await,
                DocumentCommand::Reconcile { digest, id } => {
                    documents::reconcile(&choose()?, &journal, &digest, &id).await
                }
            }
        }
    }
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
