//! Command line interface definitions.

use clap::{Parser, Subcommand};
use std::path::PathBuf;

/// NetherNet LAN discovery and signaling multiplexer.
#[derive(Debug, Parser)]
#[command(name = "rustmine", version, about)]
pub struct Cli {
    /// Path to the YAML configuration file.
    #[arg(
        long,
        env = "RUSTMINE_CONFIG",
        default_value = "/etc/rustmine/config.yaml",
        global = true
    )]
    pub config: PathBuf,

    /// Command to run; defaults to `run`.
    #[command(subcommand)]
    pub command: Option<Command>,
}

/// Top-level commands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the router.
    Run,
    /// Parse and validate the configuration, then exit.
    Check,
    /// Query a status endpoint's health route.
    Healthcheck {
        /// URL of the health endpoint.
        #[arg(long, default_value = "http://127.0.0.1:9101/healthz")]
        url: String,
    },
    /// Reconcile providers once and print the resulting backends.
    ShowBackends,
    /// Print a Docker socket's group id as a container sees it.
    DockerSocketGid {
        /// Path to the Docker socket.
        #[arg(default_value = "/var/run/docker.sock")]
        path: PathBuf,
    },
}
