# Test coverage reporting — design

**Status:** approved 2026-11-28
**Date:** 2026-11-28
**Supersedes:** nothing. Adds the coverage tooling the 2026-11-22 design left out.

## Intent

The project ships 97 tests and has never measured what they execute. Nobody can
say which lines the suite misses, and the gaps that exist are not visible in
review. Measure the suite locally with one command, and publish the same
measurement on every push and pull request so it is visible without a local
checkout.

## Goals

- `just coverage` runs the suite under instrumentation and prints a per-file table.
- The nix dev shell provides the tool, so `nix develop` needs no install step.
- CI runs the same measurement on every push and PR, prints the table to the job
  log and the step summary, and attaches `lcov.info` and an HTML report to the run.
- One tool version locally and in CI.

## Non-goals

- No threshold, no `--fail-under-lines`, no merge blocking on a percentage.
- No badge, no Codecov or any other service: the numbers never leave the runner.
- No doc-test coverage; `src/` contains no doc tests.
- `just coverage` stays out of `just check`: it re-runs the whole suite instrumented.
- No `--ignore-filename-regex` and no excluded files; the number reports the whole
  crate, `main.rs` and `logging.rs` included.

## Anti-goals

- A green badge earned by silently dropping files from the report.
- A CI job that fails on a coverage percentage while the tests pass.
- Two tool versions, so a local number and a CI number disagree.

## Constraints

- The dev shell builds on `x86_64-linux`, `aarch64-linux`, `aarch64-darwin` and
  `x86_64-darwin`; a Linux-only tool would break half of them.
- nixpkgs' rustc ships no `llvm-tools-preview` component, and `llvm-profdata`
  rejects profile data written by a different LLVM major. The LLVM tools must be
  the ones rustc itself was built against.
- Every action is pinned to a full commit SHA; `permissions: {}` at workflow level,
  each job granting only what it needs.
- `cargo-llvm-cov` 0.9.1 is the version the locked nixpkgs ships (`flake.lock`
  pins a revision whose `cargo-llvm-cov` is 0.9.1, not the 0.9.2 on current
  master); CI pins the same 0.9.1, and a `flake.lock` bump that brings a newer
  version bumps the CI pin in the same commit.
- Baseline measured on this commit: about 87.6% lines and 83.6% regions over 99
  tests (the figures drift a few tenths between runs).

## Approaches considered

1. **`cargo-llvm-cov`** *(chosen)* — source-based LLVM coverage through `rustc
   -Cinstrument-coverage`, wrapping `cargo test`. Per-file table, HTML and lcov;
   runs on Linux and macOS; used by rust-lang's own repositories.
2. **`cargo-tarpaulin`** — ptrace-based, Linux only (breaks the two darwin dev
   shells), line-only, and noisier on async code.
3. **`grcov` with hand-wired `RUSTFLAGS`** — still needs the same LLVM tools, adds
   a report merger, and loses cargo-llvm-cov's test-run wrapper and `--locked` pass-through.
4. **`cargo nextest` + `llvm-cov`** — a second test runner for a repository that
   runs plain `cargo test` everywhere else; nothing here needs nextest.

For CI wiring, a **separate job** was chosen over folding the run into the
existing `rust` job: the existing job reports fmt, clippy and test together, and a
coverage failure there would be indistinguishable from a lint failure. It was also
chosen over a nightly-scheduled job, which would leave pull requests unmeasured.

## Design

### Tool and version

`cargo-llvm-cov` 0.9.1, both in the dev shell (from the locked nixpkgs) and in CI
(from the tool's own release binaries). `rustup component add llvm-tools-preview`
where rustup is the toolchain source; the nix shell supplies the same binaries
from its own LLVM.

### `flake.nix` — dev shell

Add to the dev shell's `packages`, and export the matching tools:

```nix
let
  # The LLVM rustc was built against. pkgs.llvmPackages.llvm is a different
  # build and llvm-profdata refuses its profile format.
  llvm = pkgs.rustPlatform.rust.rustc.llvmPackages.llvm;
in
  ...
  packages = with pkgs; [
    # ...
    cargo-llvm-cov
    llvm
  ];

  LLVM_COV = "${llvm}/bin/llvm-cov";
  LLVM_PROFDATA = "${llvm}/bin/llvm-profdata";
```

`shellHook` gains one echo line beside the existing `cargo test` one:
`just coverage`.

### `justfile` — one recipe

```just
# Measure test coverage over the suite; `just coverage --html` writes the report.
coverage *args:
    cargo llvm-cov {{args}}
```

Unlocked and argument-passthrough, like the other recipes. Default output is
cargo-llvm-cov's per-file table with missed-line counts; `--html`,
`--lcov --output-path <file>` and `--summary-only` come through `*args`.

### `ci.yml` — a `coverage` job

```yaml
  coverage:
    name: coverage
    runs-on: ubuntu-latest
    permissions:
      contents: read
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
      - uses: dtolnay/rust-toolchain@df2a88e9fe4098bad09cb42c3dec7187f15861fc # master
        with:
          toolchain: stable
          components: llvm-tools-preview
      - uses: Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0 # v2.9.3
      - uses: taiki-e/install-action@18101caa61cb89118e2ee749786f33c6d1f8a8cb # v2.90.9
        with:
          tool: cargo-llvm-cov@0.9.1
      - name: Run the suite under instrumentation
        run: cargo llvm-cov --locked --no-report
      - name: Summarise
        run: |
          cargo llvm-cov report --summary-only | tee coverage.txt
          {
            echo '### Coverage'
            echo '```'
            cat coverage.txt
            echo '```'
          } >> "$GITHUB_STEP_SUMMARY"
      - name: Write reports
        run: |
          cargo llvm-cov report --html
          cargo llvm-cov report --lcov --output-path lcov.info
      - uses: actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9 # v7.0.2
        with:
          name: coverage
          path: |
            coverage.txt
            lcov.info
            target/llvm-cov/html
          if-no-files-found: error
```

Two-phase on purpose: the suite runs once under instrumentation
(`--no-report`), and the report commands read the same profile data. `--html` and
`--lcov` cannot be combined in one invocation (checked with 0.9.2; the dev shell
and CI pin 0.9.1), hence two calls.

`taiki-e/install-action` pulls the release binaries and is what rust-lang's
repositories use; the alternative, `cargo install cargo-llvm-cov --locked
--version 0.9.1`, adds no action but costs roughly a minute per run.

The job is blocking in the ordinary sense — it goes red when the tests fail — and
carries no `continue-on-error`. It does not gate on a percentage.

### `CONTRIBUTING.md`

One line in the "Building and testing" block beside `just test`, plus a sentence
saying coverage is measured rather than gated and that CI attaches the same
numbers to the run.

## Left to the builder

- Comment wording in `ci.yml` and `flake.nix`, following the existing
  comment-per-non-obvious-thing style.
- Whether the artifact uses `if-no-files-found: error` at the job level or per path
  (the sketch uses the job level).
- Artifact retention, left at the GitHub default.
