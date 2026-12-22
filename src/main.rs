use std::{
    io::{ErrorKind, Write},
    process::ExitCode,
};

use anyhow::{Context, Result};
use clap::Parser;

mod app;
mod broker;
mod cli;
mod clock;
mod commands;
mod company;
mod config;
mod console;
mod files;
mod http;
mod locks;
mod qbo;
mod secrets;
mod session;
mod setup;
mod table;

#[tokio::main]
async fn main() -> ExitCode {
    let cli = cli::Cli::parse();
    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: cli::Cli) -> Result<()> {
    let settings = dirs::config_dir()
        .context("could not find the user configuration directory")?
        .join("qbo");
    let data = dirs::data_local_dir().context("could not find the local data directory")?;
    let company_variable = std::env::var("QBO_COMPANY").ok();
    let output = commands::run(
        &app::App {
            secrets: &secrets::PlatformStore,
            config: &config::ConfigFile {
                path: settings.join("config.toml"),
            },
            locks: &locks::FileLocks {
                directory: settings.join("locks"),
            },
            clock: &clock::SystemClock,
            console: &console::Terminal,
            files: &files::PrivateFiles,
            broker_http: &http::Http::for_broker()?,
            accounting_http: &http::Http::for_accounting()?,
        },
        cli,
        company_variable.as_deref(),
        &commands::Paths {
            journal: data.join("qbo-sales"),
        },
    )
    .await?;
    match writeln!(std::io::stdout().lock(), "{output}") {
        // The reader of a pipe, such as `head`, may stop early.
        Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(()),
        result => result.context("could not write the output"),
    }
}
