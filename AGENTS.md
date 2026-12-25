# AGENTS.md — Operational Contract for AI Coding Agents

This file defines how automated coding agents must operate in the `waywi` repository. It intentionally does **not** duplicate technical rules; all technical standards live exclusively in [`CODERULE.md`](CODERULE.md).

---

## 1. Mandatory Reading Order & Precedence

Before planning or editing any code, you **MUST** inspect these files in order:

1. **[`CODERULE.md`](CODERULE.md)** — Single source of truth for all rules (`MECH`, `ARCH`, `API`, `ERR`, `MIC`, `PERF`, `WAY`, `PROV`, `SAFE`, `CONC`, `SEC`, `LIFE`), rationales, exceptions, code patterns, and lint baselines. Every `MUST` / `MUST NOT` rule there is binding.
2. **[`CONTRIBUTING.md`](CONTRIBUTING.md)** — Contribution workflow, Conventional Commit format, and mandatory verification commands.
3. **[`docs/architecture.md`](docs/architecture.md)**, root **`Cargo.toml`** (lint configuration and feature flags), and **`clippy.toml`** — Crate/domain boundaries, feature matrix, and enforced compiler/Clippy lints.

If anything in this file appears to conflict with a specific technical rule in `CODERULE.md`, follow `CODERULE.md` and report the conflict.

---

## 2. Core Agent Guardrails

1. **Enforce strict neutrality (`MECH-01`..`MECH-04`)**: Never introduce opinionated widgets, default themes, hardcoded color schemes, fabricated fallback telemetry, or permanent idle background threads. `waywi` provides neutral data, primitives, headless controllers, and control mechanisms only.
2. **Read before writing**: Inspect surrounding modules, domain boundaries, and existing primitives before writing new code. Do not invent duplicate abstractions when an existing primitive already serves the domain.
3. **Scoped, clean diffs**: Keep changes strictly aligned with the user's request. Do not modify unrelated files or leave dead code, `todo!()`, `unimplemented!()`, `dbg!()`, or `println!()` behind.
4. **No silent lint/error workarounds**:
   * Never weaken lint configurations in `Cargo.toml` or `clippy.toml` to get a green build.
   * Never insert `.unwrap()` in non-test code, bare `let _ = ...` without a justifying comment, or bare `#[allow(...)]` (outside the narrow `#[cfg(...)]` / macro exception with a justifying comment permitted by `MIC-12`).
   * When an exemption permitted by `CODERULE.md` is genuinely needed, use `#[expect(clippy::..., reason = "...")]` (`MIC-12`).
5. **Preserve structural & security invariants**: Never reorder struct fields annotated with `// DROP ORDER MATTERS` (`SAFE-05`), delete static `size_of` assertions (`PERF-04`), break `#[repr(C)]` layouts, break `--no-default-features` compilation (`API-04`), log/expose secrets (`SEC-04`), or weaken local IPC peer-auth / `CLOEXEC` checks (`SEC-05`).
6. **Keep public documentation & Rustdoc user-facing**: Never insert internal Rule IDs (`MECH-01`, `ARCH-02`, `SEC-03`, `SAFE-07`, etc.), `CODERULE.md` references, refactor phase labels, or internal architectural layer numbers into Rustdoc (`//!`, `///`), `Cargo.toml` descriptions, `README.md`, `CHANGELOG.md`, or `docs/*.md`. Write clean, idiomatic library documentation for end users; cite Rule IDs strictly in code reviews, PR discussions, and completion summaries.

---

## 3. Mandatory Verification

After your final edit, execute the verification workflow from [`CONTRIBUTING.md`](CONTRIBUTING.md):

* **Always run** (scoped to touched crates during iteration, full workspace before finishing cross-crate edits):
  * `cargo fmt --all -- --check`
  * `cargo clippy --workspace --all-targets --all-features -- -D warnings`
  * `cargo check --workspace --no-default-features` and `cargo check --workspace --all-features`
  * `cargo test --workspace --no-default-features --lib`
  * `cargo test --workspace`
  * `cargo test --workspace --all-features`
  * `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features`
* **Run conditionally**:
  * Touched any non-FFI `unsafe` code -> `cargo +nightly miri test` (scoped to the workspace's pure-Rust `unsafe` unit test modules, per `SAFE-07`)
  * Touched any `Cargo.toml` features -> verify affected partial feature combinations (`cargo hack check --each-feature` if installed, or explicit `--no-default-features --features <feat>` checks per `API-04`)
  * Touched any `Cargo.toml` dependencies -> `cargo deny check` and `cargo machete`

**Honesty rule**: Never claim a check passed unless you actually executed it after your final edit. If any tool or toolchain (`miri`, `cargo-hack`, `cargo-deny`, `cargo-machete`) is unavailable in the environment, explicitly list what was skipped and why.

---

## 4. Escalation Gates — Ask Before Proceeding

Unless the current user prompt explicitly authorizes the action, pause and ask for approval before:

1. **Adding or upgrading a dependency**, especially any `proc_macro` crate (`SEC-02`, `SEC-03`).
2. **Creating, splitting, merging, or rewiring crates** (`ARCH-01`, `ARCH-02`).
3. **Introducing a new `unsafe` abstraction** or altering existing `// DROP ORDER MATTERS` invariants (`SAFE-01`..`SAFE-07`).
4. **Changing public facade or prelude contracts** (`API-01`..`API-10`) unless explicitly requested.
5. **Altering core architecture** (event-loop/threading model, renderer pipeline, IPC/config compatibility) (`LIFE-04`).
6. **Weakening or disabling any lint** in `Cargo.toml` or `clippy.toml`.

---

## 5. Testing & Completion Reporting

* Every bug fix must add a deterministic headless regression test (or `proptest` case) inside the crate's unit tests or single integration test binary (`tests/integration/main.rs`)—never use `thread::sleep` (`LIFE-01`, `LIFE-02`, `LIFE-03`).
* Keep final summaries concise and factual:
  1. Summary of modified files and behavioral impact.
  2. Relevant Rule IDs from `CODERULE.md` that governed non-obvious decisions.
  3. Exact verification commands executed and their real results (including any skipped checks).
