//! Regression guard for the declared minimum Rust version.
//!
//! The crate uses edition 2024 (1.85), `u64::is_multiple_of` (1.87), and
//! let-chains in `if let ... && ...` (1.88), but declared no `rust-version`,
//! so Cargo could neither check the floor nor use it for dependency
//! resolution.

use std::fs;

#[test]
fn the_manifest_declares_a_minimum_rust_version() {
    let manifest = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .expect("Cargo.toml is readable");

    let version = manifest
        .lines()
        .find_map(|line| line.trim().strip_prefix("rust-version"))
        .and_then(|rest| rest.split('"').nth(1))
        .expect("Cargo.toml declares rust-version");

    let (major, minor) = version
        .split_once('.')
        .expect("rust-version is major.minor");
    let major: u32 = major.parse().expect("numeric major");
    let minor: u32 = minor.parse().expect("numeric minor");

    assert!(
        (major, minor) >= (1, 88),
        "edition 2024 + is_multiple_of + let-chains need at least 1.88, declared {version}"
    );
}
