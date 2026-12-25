# Contributing to `waywi`

Thank you for contributing to `waywi`. This guide defines the contribution workflow, local verification gates, commit conventions, and pull request checklist.

## Code Rules (Single Source of Truth)

All code in this repository must comply with **[`CODERULE.md`](CODERULE.md)**, which holds the authoritative definitions, rationales, trade-offs, and code examples for every rule category:

* `MECH` — Neutrality (*mechanism, not policy*), headless controllers, authoritative raw system truth, and the Zero-Idle guarantee
* `ARCH` — Flat workspace/domain boundaries, acyclic dependency graph, generational flat storage without arena pinning, unidirectional UI pipeline, and Sans-IO pure parsers
* `API` — Minimal visibility, third-party type isolation, `#[non_exhaustive]`, additive features, standard traits, precise RPIT captures, `# Blocking` docs, and curated prelude
* `ERR` — Failure taxonomy, structured library errors with `source()`, error sizing, `.unwrap()` prohibition, lightweight `tracing` facade, and Log Once
* `MIC` — Hidden panics, UTF-8 safety, unit newtypes, numeric casts, exhaustive matching, module-qualified imports, focused control flow, and tracked `#[expect]`
* `PERF` — Zero per-frame hot-path allocations with shrink thresholds, deterministic collections, monomorphization control, and measured optimizations
* `WAY` — Non-blocking dispatch, atomic `wl_surface.commit`, VSync pacing, hotplug, input/hover teardown resets, lazy seat-exclusive protocols, bounded caches, and anti-`SIGBUS` SHM / GPU-surface isolation
* `PROV` — Unified deadline-bounded D-Bus primitives with `NoReplyExpected` teardown, call-storm caps & latest-wins coalescing, daemon restart resilience, zero-subprocess telemetry, anti-hang mount filtering, and RT-safe/passive audio
* `SAFE` — `unsafe` isolation, raw pointer hygiene, zero `static mut`/env mutation, `OwnedFd`, `// DROP ORDER MATTERS`, panic-free `Drop`, and Miri
* `CONC` — Bounded channels/coalescing, non-blocking UI teardown, suspend-safe O(1) timers, minimal lock scopes with uniform `PoisonError` policy, and cancellation safety
* `SEC` — Untrusted input bounds, `cargo-deny` dependency budgets, macro restraint, secret zeroization/redaction & clipboard privacy, and local IPC `SO_PEERCRED` / `CLOEXEC` FD hygiene
* `LIFE` — Single-binary integration tests per crate, headless deterministic testing, `proptest`/fuzzing, ADRs, and fast build setup

Reviewers cite issues by Rule ID (e.g., `MECH-01`, `MIC-06`, `WAY-09`, `PROV-07`, `SEC-04`). Any justified deviation from a `MUST` rule requires an inline explanation (`// REASON:` or `#[expect(..., reason = "...")]`) or a linked ADR.

---

## Before You Start

1. Read [`CODERULE.md`](CODERULE.md) and [`docs/architecture.md`](docs/architecture.md).
2. Confirm your proposed change respects **`MECH-01` (Mechanism, Not Policy)**: `waywi` provides neutral data, primitives, headless controllers, and control methods—never opinionated widgets or themes.
3. Open an issue first before introducing new crates, changing dependency boundaries, altering core threading/rendering pipelines, or adding third-party dependencies.
4. Keep pull requests focused on one logical change; separate mechanical cleanups from behavioral changes.

---

## Local Verification Workflow

Run all applicable gates locally before opening a pull request. CI enforces these checks:

```bash
# 1. Formatting
cargo fmt --all -- --check

# 2. Strict lints across all targets and features
cargo clippy --workspace --all-targets --all-features -- -D warnings

# 3. Additive feature verification (API-04)
cargo check --workspace --no-default-features
cargo check --workspace
cargo check --workspace --all-features
# Optional/CI partial-feature sweep when touching Cargo features:
cargo hack check --workspace --each-feature --no-dev-deps

# 4. Documentation integrity (API-10)
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features

# 5. Headless & integration test matrix (LIFE-01, LIFE-02)
cargo test --workspace --no-default-features --lib
cargo test --workspace
cargo test --workspace --all-features

# 6. Undefined Behavior verification for pure-Rust unsafe modules (SAFE-07)
# Run scoped to pure-Rust (non-FFI) unsafe unit test modules as configured in CI:
cargo +nightly miri test --workspace --no-default-features --lib -- <unsafe_module_filter>

# 7. Supply chain & unused dependency hygiene (SEC-02)
cargo deny check
cargo machete
```

---

## Commit & Pull Request Conventions

### Conventional Commits
Use `<type>(<scope>): <summary>` in imperative present tense:

* `feat(layout): snap fractional logical bounds to physical buffer pixels`
* `fix(wayland): reset pressed keys on wl_keyboard::leave`
* `perf(render): enforce shrink bound on persistent scratch buffers`
* `chore(deps): tighten cargo-deny license and duplicate checks`
* `docs(adr): record flat workspace crate boundaries`

### Architecture Decision Records (ADRs)
Any PR introducing or altering a high-cost architectural decision (crate boundaries, event-loop/threading design, renderer architecture, IPC schemas, or public SemVer contracts) must update [`docs/architecture.md`](docs/architecture.md) and include a concise 1-page ADR under `docs/adr/` (`LIFE-04`).

---

## Pre-PR Checklist

- [ ] Code complies with [`CODERULE.md`](CODERULE.md) and preserves strict neutrality (`MECH-01`..`MECH-04`).
- [ ] All verification gates (`fmt`, `clippy`, feature matrix, `doc`, `test`, `miri`, `deny`, `machete`) pass with zero warnings.
- [ ] Bug fixes include a deterministic headless regression test (or `proptest` case) with no `thread::sleep` (`LIFE-02`, `LIFE-03`).
- [ ] Integration tests live as submodules inside each crate's single integration test binary (`LIFE-01`).
- [ ] New public items use minimal visibility (`API-01`), rustdoc comments, `# Blocking` notes on sync I/O (`API-09`), and `# Errors` / `# Panics` / `# Safety` sections where applicable.
- [ ] Secrets and credentials are zeroized before drop, redacted in `Debug`, and excluded from `tracing` (`SEC-04`); local IPC checks peer UID and internal FDs use `CLOEXEC` (`SEC-05`).
- [ ] New `unsafe` code includes `/// # Safety`, `// SAFETY:` (`SAFE-01`), and Miri coverage (`SAFE-07`).
- [ ] Any complexity-adding optimization includes before/after benchmark numbers (`PERF-07`).
- [ ] Any new dependency is justified, license-compatible, and passes `cargo deny check` (`SEC-02`).
