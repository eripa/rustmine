//! Binary entry point.

use anyhow::Result;
use clap::Parser;
use rustmine::cli::{Cli, Command};
use rustmine::config::Config;
use rustmine::logging::init_logging;
use rustmine::status::{Counters, StatusState, spawn_status_server};
use std::path::PathBuf;
use std::sync::Arc;

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command.unwrap_or(Command::Run) {
        Command::Check => {
            Config::load(&cli.config)?;
            println!("configuration OK");
            Ok(())
        }
        Command::Run => run(cli.config),
        Command::Healthcheck { .. } => Ok(()),
        Command::ShowBackends => Ok(()),
    }
}

fn run(config_path: PathBuf) -> Result<()> {
    let config = Config::load(&config_path)?;
    init_logging(config.log_format);

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    runtime.block_on(async move {
        let counters = Arc::new(Counters::default());
        let status = StatusState::new(config.listen, counters);
        let _status_task = spawn_status_server(config.status_listen, status)?;

        wait_for_shutdown().await;
        Ok::<(), anyhow::Error>(())
    })
}

/// Resolve on SIGTERM or SIGINT.
async fn wait_for_shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};

        let mut terminate = signal(SignalKind::terminate()).expect("installing SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate.recv() => {}
        }
    }

    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
