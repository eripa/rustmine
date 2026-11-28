//! Regression guard for the manifest's lint policy.
//!
//! The policy used to exist only as CI flags (`cargo clippy -- -D warnings`),
//! so a local `cargo test` or a downstream `cargo install` build did not apply
//! it. `[lints]` makes the policy travel with the crate.

use std::fs;

#[test]
fn the_manifest_declares_a_lint_policy() {
    let manifest = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .expect("Cargo.toml is readable");

    assert!(
        manifest.contains("[lints.rust]"),
        "Cargo.toml has no [lints.rust] table"
    );
    assert!(
        manifest.contains("[lints.clippy]"),
        "Cargo.toml has no [lints.clippy] table"
    );
    assert!(
        manifest.contains("unused_must_use"),
        "the policy should cover silently dropped Results"
    );
}
