//! rustmine — NetherNet LAN discovery and signaling multiplexer.

// This crate parses untrusted datagrams off the LAN, so the absence of
// `unsafe` is a property worth enforcing rather than a convention.
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![deny(rustdoc::broken_intra_doc_links)]

pub mod app;
pub mod backend;
pub mod cli;
pub mod config;
pub mod healthcheck;
pub mod logging;
pub mod metrics;
pub mod nethernet;
pub mod router;
pub mod status;
