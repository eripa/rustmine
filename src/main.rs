//! Binary entry point.

use anyhow::Result;
use clap::Parser;
use rustmine::cli::{Cli, Command};
use rustmine::config::Config;

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command.unwrap_or(Command::Run) {
        Command::Check => {
            Config::load(&cli.config)?;
            println!("configuration OK");
        }
        Command::Run => {}
        Command::Healthcheck { .. } => {}
        Command::ShowBackends => {}
    }

    Ok(())
}
