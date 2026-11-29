//! Binary entry point.

#![forbid(unsafe_code)]

use anyhow::{Context, Result};
use clap::Parser;
use rustmine::app::App;
use rustmine::cli::{Cli, Command};
use rustmine::config::Config;
use rustmine::logging::init_logging;
use std::path::PathBuf;

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command.unwrap_or(Command::Run) {
        Command::Check => {
            let config = Config::load(&cli.config)?;
            for warning in config.warnings() {
                eprintln!("warning: {warning}");
            }
            println!("configuration OK");
            Ok(())
        }
        Command::Run => run(cli.config),
        Command::Healthcheck { url } => {
            rustmine::healthcheck::check(&url)?;
            println!("healthy");
            Ok(())
        }
        Command::ShowBackends => {
            let config = Config::load(&cli.config)?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let backends = runtime.block_on(rustmine::app::list_backends(&config))?;
            for spec in backends {
                println!("{}\t{}\t{}", spec.provider, spec.name, spec.address);
            }
            Ok(())
        }
        Command::DockerSocketGid { path } => {
            let gid = rustmine::backend::docker::socket_gid(&path)
                .with_context(|| format!("cannot read the group of {}", path.display()))?;
            println!("{gid}");
            Ok(())
        }
    }
}

fn run(config_path: PathBuf) -> Result<()> {
    let config = Config::load(&config_path)?;
    init_logging(config.log_format);

    for warning in config.warnings() {
        tracing::warn!("{warning}");
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    runtime.block_on(async move {
        let app = App::build(config)?;
        app.run(wait_for_shutdown()).await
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
