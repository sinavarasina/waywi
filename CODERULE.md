# `waywi` Code Rules & Engineering Standards

This document is the **single source of truth** for philosophy, architecture, public API contracts, Wayland and Linux provider invariants, safety, performance, and idiomatic Rust code-level rules in `waywi`.

During code review, reviewers cite rules by their **Rule ID** (e.g., `MECH-01`, `MIC-06`, `WAY-09`, `PROV-07`, `SEC-04`, `SAFE-03`).

## Compliance Levels

* **`MUST` / `MUST NOT`**: Mandatory. Any deviation requires an explicit written justification in a code comment (`// REASON:` or `#[expect(..., reason = "...")]`) or an Architecture Decision Record (`docs/adr/`).
* **`SHOULD`**: Strong default. May be relaxed only when module-specific constraints clearly outweigh the benefit.

---

## 0. Core Philosophy: Mechanism, Not Policy (`MECH`)

| ID & Level | Rule | Rationale (Failure Prevented) | Trade-off / Exception |
|---|---|---|---|
| **MECH-01** `MUST` | `waywi` must remain **strictly neutral**: expose only data snapshots, typed primitives, layout/render/protocol mechanisms, headless state controllers, and control methods. **MUST NOT** ship opinionated widgets (e.g., styled buttons, bars, launchers, themed components), default themes, hardcoded color palettes, or user-specific UI policies. | Built-in widget opinions couple visual design to the library, force consumers to fight defaults, inflate API surface, and blur separation of concerns. Widget implementation and visual policy belong exclusively to library users. | Pure data structures modeling domain concepts (e.g., calendar grids, selection state, slider math) are permitted because they carry zero visual or styling policy. |
| **MECH-02** `MUST` | All UI interaction state controllers (animation, focus, list selection, slider, scroll, text input) must be **pure-mechanism and headless**, completely decoupled from rendering, styling, and Wayland I/O. | Ensures users can pair any controller with any visual representation while keeping controller logic 100% deterministically testable without a display server. | Consumers write thin glue connecting controller state to their own rendering code. |
| **MECH-03** `MUST` | Expose **raw system truth without hidden policy or silent side-effects**: unavailable hardware, driver, or permission metrics return `None` (never fabricated estimates); probing must not trigger D-Bus auto-activation; parsers and readers must never silently mutate user files; prefer authoritative kernel, protocol, or graph metadata (e.g., `sysfs` device attributes, PipeWire link graphs) over brittle display-name heuristics. | Synthetic fallbacks, hidden mutations, and string-guessing produce unpredictable behavior across diverse Linux environments (containers, sandboxes, non-EFI hosts, compositors, mixed network/audio stacks). | Explicit mutating operations are permitted when clearly named and documented. |
| **MECH-04** `MUST` | Uphold the **Zero-Idle Guarantee**: when no animations or subscriptions are active, the runtime must settle to **0% idle CPU/GPU, 0 timer wakeups, and 0 idle background threads**. Workers must spawn lazily on subscription and exit automatically on unsubscribe; animations must detect settlement and stop requesting frames. | Desktop shells, bars, and overlays run continuously; idle wakeups or resident unused threads waste battery and memory. | Unconditional background polling and permanently resident idle worker pools are forbidden. |

---

## 1. Architecture & Dependency Boundaries (`ARCH`)

| ID & Level | Rule | Rationale (Failure Prevented) | Trade-off / Exception |
|---|---|---|---|
| **ARCH-01** `MUST` | Enforce clear, cohesive domain boundaries across modules and crates. In a Cargo workspace, keep member crates flat under `crates/<crate-name>/` (directory name identical to crate name) behind a thin public facade. | In large Rust codebases, monolithic crates and god-files slow compilation and blur ownership, while nested crate directories obscure Cargo's flat namespace. | Avoid artificial micro-splitting that introduces orphan-rule friction and conversion boilerplate. |
| **ARCH-02** `MUST` | Maintain a strictly **acyclic, layered dependency graph**: core primitives -> headless mechanisms -> scene/layout/render -> parallel platform/provider domains -> runtime -> public facade. **MUST NOT** create a catch-all utility module/crate or allow peer coupling between parallel platform/provider domains. | A monolithic shared utility layer becomes a serial compilation bottleneck and entangles unrelated domains. | Duplicating a tiny 5–10 line internal helper across two domains is preferable to coupling their dependency graphs. |
| **ARCH-03** `MUST` | Store retained scene/node trees in flat storage referenced via typed generational IDs, paired with scoped frame arenas and pooled pass accumulators. **MUST NOT** build node graphs using `Rc<RefCell<T>>` or `Arc<Mutex<T>>`. Retained and memoized subtrees must never pin transient frame-arena allocations across frames, and memo caches must invalidate cleanly on output, scale, and resize transitions. | UI event dispatch is prone to re-entrancy (`BorrowMutError` panics with `RefCell`, deadlocks with `Mutex`), reference cycles, and arena slab pinning leaks. Generational handles catch stale IDs safely and improve CPU cache locality. | Node access passes through storage handles rather than direct pointer dereferencing. |
| **ARCH-04** `MUST` | Enforce unidirectional UI execution: **State -> Diff -> Layout -> Compose -> Render -> Commit**. Render and layout passes must never mutate application state directly. | Mid-render mutations cause infinite redraw loops, 1-frame visual lag, and non-reproducible state bugs. | Effects discovered during layout or render (such as measured bounds) must be emitted via bounded deferred events or commands for the next pass or frame. |
| **ARCH-05** `MUST` | Enforce a **Sans-IO & Pure-Parser split**: every Linux `/proc`/`/sys`/`efivars`, XDG file, compositor IPC, D-Bus property map, asset header, and protocol handler must separate pure `parse_*` / state-machine logic from I/O `read_*` / transport code. | Enables fast, deterministic unit and property tests in CI independent of host kernel, hardware, desktop environment, or active system daemons. | Thin transport glue that strictly wires streams to pure parsers need not be over-abstracted. |
| **ARCH-06** `SHOULD` | Maintain `docs/architecture.md` (domain/crate boundaries and cross-boundary invariants), `docs/adr/` (major irreversible decisions), and Rust-based repository automation (`xtask`) rather than complex shell scripts. | Keeps architectural invariants centralized and type-checks repository automation across environments. | Single-line CI invocations may stay directly in workflow YAML files. |
| **ARCH-07** `MUST` | Use flat module files (`foo.rs` paired with `foo/bar.rs`) instead of `foo/mod.rs` across library and binary sources. | Eliminates dozens of indistinguishable `mod.rs` editor tabs and enforces one uniform module layout across the entire codebase. | Test helper directories under `tests/` may use `mod.rs` only where Cargo requires a shared non-test submodule layout. |

---

## 2. Public API & `crates.io` / SemVer Discipline (`API`)

| ID & Level | Rule | Rationale (Failure Prevented) | Trade-off / Exception |
|---|---|---|---|
| **API-01** `MUST` | Default all items to private visibility. Escalate gradually: private -> `pub(super)` -> `pub(crate)` -> `pub`. | Unnecessary `pub` items disable compiler dead-code detection and lock internal details into permanent SemVer commitments. | Requires deliberate promotion when exposing items across boundaries. |
| **API-02** `MUST` | Do not expose third-party crate types (Wayland client proxies, D-Bus/zvariant types, GPU backend types, codec types) in `pub` signatures unless explicitly contracted. | Every major bump of an exposed dependency forces a breaking SemVer bump in `waywi` and creates version conflicts for downstream users. | Explicit raw-handle interop APIs must be isolated behind opt-in feature flags. |
| **API-03** `MUST` | Mark public error `enum`s, event `enum`s, and extensible public data/configuration `struct`s with `#[non_exhaustive]`. | Adding a new enum variant or struct field to a plain public type is a SemVer breaking change in Rust. | External callers construct extensible structs via constructors/builders and include `_ =>` when matching external enums. |
| **API-04** `MUST` | Keep all Cargo feature flags strictly **additive**. `--no-default-features`, default features, `--all-features`, and individual/partial feature combinations (verified via CI feature matrix or `cargo hack check --each-feature`) must compile cleanly; disabled optional capabilities must return structured errors. | Cargo unifies features across the dependency graph; mutually exclusive features, `compile_error!` guards, or unguarded cross-feature `#[cfg]` assumptions break downstream workspaces. | Optional backends must coexist in the same build and be selected via configuration or constructors. |
| **API-05** `MUST` | Use the **Sealed Trait** pattern for any public trait that must only be implemented internally by `waywi`. | Adding a method to an unsealed public trait is a breaking change if external crates can implement it. | Intentionally restricts external implementations where internal evolution is needed. |
| **API-06** `MUST` | Follow Rust API Guidelines naming (`as_` cheap borrow, `to_` allocating conversion, `into_` consumes `self`, `is_`/`has_` bool, no `get_` prefix for standard getters). Mark pure functions, builders, and RAII guards with `#[must_use]`. Keep any public `prelude` strictly curated to core primitives and traits. | Aligns with `std` ergonomics; `#[must_use]` catches silently dropped builders and guards; a tight prelude prevents namespace pollution across domains. | `get_` remains appropriate for index/key lookups returning `Option`; domain-specific provider types remain under explicit module paths. |
| **API-07** `MUST` | Implement standard traits consistently on public types **where semantically valid** (`Debug`, `Clone`, `PartialEq`, `Eq`, `Hash`, `Default`, and `Display` for errors/units). Add compile-time `Send`/`Sync` assertions on public types guaranteed to be thread-safe. Implement `From` (never `Into` directly), and avoid nested generic parameters that break call-site type inference (e.g., `impl Into<Option<impl AsRef<str>>>`). | Ensures types integrate cleanly with `std` collections and multithreaded code, prevents silent `Send`/`Sync` regressions, and keeps call sites ergonomic without turbofish noise. | Float-bearing geometry (`f32`/`f64`) omits `Eq`/`Hash`; closure-carrying types omit `PartialEq`/`Eq`; intentionally single-threaded handles document their `!Send`/`!Sync` semantics clearly. |
| **API-08** `MUST` | On public functions returning `impl Trait` (RPIT), specify precise lifetime captures (`+ use<...>`) whenever the returned opaque type does not need to borrow unrelated input lifetimes. | Return-position `impl Trait` captures all in-scope lifetime parameters by default; over-capturing unnecessarily extends input borrows and breaks valid caller borrow scopes. | Functions that legitimately borrow all input lifetimes do not need redundant capture lists. |
| **API-09** `MUST` | Document every synchronous I/O public function with a `/// # Blocking` section instructing interactive UI callers to offload work off the UI thread. Suffix synchronous D-Bus/IPC queries with `_blocking`. | Prevents users from inadvertently stalling the Wayland/UI dispatch thread with synchronous filesystem or IPC calls. | Pure in-memory parsers (`parse_*`) and lock-free/cached reads do not carry `# Blocking`. |
| **API-10** `SHOULD` | Declare an explicit MSRV (`rust-version`) in `Cargo.toml`, verify it in CI, and keep `cargo doc --no-deps` warning-free. | Prevents accidental toolchain breakage for `crates.io` users and catches broken intra-doc links immediately. | Delays adopting newer toolchain features until MSRV is bumped deliberately. |

---

## 3. Error Handling, Panics, & Unwrap Policy (`ERR`)

| ID & Level | Rule | Rationale (Failure Prevented) | Trade-off / Exception |
|---|---|---|---|
| **ERR-01** `MUST` | Classify failures strictly: `Result<T, E>` for expected runtime/external failures, `Option<T>` for normal absence, and `panic!` / `debug_assert!` only for broken internal invariants (programmer bugs). | Converting internal logic bugs into `Err` creates untestable fake error paths; panicking on I/O or protocol failures crashes user applications under normal conditions. | Across FFI/C callbacks, panics **must** be prevented or caught (`catch_unwind`) because unwinding across FFI is Undefined Behavior. |
| **ERR-02** `MUST` | Library crates must expose structured error types (`thiserror` or an opaque error struct with `ErrorKind`) that preserve underlying cause chains via `std::error::Error::source` (`#[source]` / `#[from]`) instead of flattening causes into opaque `String`s. Never expose `anyhow::Error` or bare `String` as the public library error type. | Callers and telemetry tools rely on programmatic matching and causal chains (`source()`) to diagnose failures without scraping error messages. | To uphold `API-02`, wrap third-party errors in an opaque internal type or `Box<dyn Error + Send + Sync>` rather than exposing external error types directly. Examples, binaries, benches, and `xtask` may use `anyhow`/`eyre`. |
| **ERR-03** `MUST` | Keep `Err` types small (target under 64–128 bytes); box large payloads inside `Box<ErrorInner>`. | `Result<T, E>` reserves stack space for `max(size_of::<T>(), size_of::<E>())` on every call, penalizing the happy path. | Incurs one heap allocation on the cold error path—consistently beneficial overall. |
| **ERR-04** `MUST NOT` | Do not use `.unwrap()` in production (non-test) code. Structure control flow to eliminate it (`let ... else`, `let`-chains, `NonZero*`, iterators). When an invariant cannot be encoded in types, use `.expect("concrete proof of why this invariant holds")`. | `.unwrap()` hides unverified assumptions during review; specific `.expect(...)` messages verify preconditions and improve crash diagnostics. | Allowed in `#[cfg(test)]` and `benches/`. Generic messages like `.expect("failed")` or `.expect("must be Some")` are rejected. |
| **ERR-05** `MUST NOT` | Do not discard a `Result` with `let _ = ...` without a comment explaining why ignoring it is safe (including channel sends during teardown). | Silent error swallowing masks dropped events, full channels, and broken teardown paths. | Acceptable for best-effort cleanup or receiver-closed shutdown sends when justified with a brief comment. |
| **ERR-06** `MUST NOT` | Never leave `println!`, `eprintln!`, or `dbg!` in library code. Depend only on the lightweight `tracing` facade (never `tracing-subscriber` in library crates), keep per-node render/layout hot loops free of costly trace formatting, and obey the **Log Once** rule. | Libraries do not own `stdout`/`stderr` or subscriber policy; logging at every `?` site produces noisy duplicate logs; hot-loop formatting degrades frame times even when filtered. | Log errors once at the handling boundary, not at every intermediate propagation frame. |

---

## 4. Micro-Rules: Daily Safety, Numerics, & Style (`MIC`)

| ID & Level | Rule | Rationale (Failure Prevented) | Trade-off / Exception |
|---|---|---|---|
| **MIC-01** `MUST` | Prefer iterators and structured slice APIs (`as_chunks`, `chunks_exact`, `windows`, `.get()`) over raw indexing (`slice[i]`, `&slice[a..b]`). **MUST NOT** use raw indexing when indices come from external input or unchecked runtime math. | Eliminates hidden out-of-bounds panics while allowing LLVM to elide bounds checks automatically in idiomatic loops. | Direct indexing is acceptable inside self-contained math/layout hot loops when bounds are statically evident or proven immediately above. |
| **MIC-02** `MUST NOT` | Never slice `&str` by raw byte offsets (`&s[..n]`). Use `.get(..n)`, `char_indices()`, or grapheme-cluster boundaries. | Rust strings are UTF-8; slicing inside a multi-byte character (emoji, CJK, accented text) panics at runtime. | Slightly more verbose text indexing, mandatory for internationalized UIs. |
| **MIC-03** `MUST` | Guard runtime integer division and modulo (`a / b`, `a % b`) with `checked_div` or `NonZero*` types. | Surface dimensions and scales are frequently `0` before initial `configure` or while unmapped; division by zero (and `i32::MIN / -1`) panics immediately. | Exempt when dividing by statically non-zero constants. |
| **MIC-04** `MUST` | Use distinct newtypes for every unit domain (logical pixels, physical buffer pixels, percentages, fractional scale factors, byte sizes, data rates, frequencies). Never pass raw `i32`/`u32`/`f32` across unit boundaries. | Prevents silent mixing of logical coordinates vs. physical buffer pixels (HiDPI blur/offset bugs) and bytes vs. KiB/bits in telemetry. | One-time operator and conversion boilerplate inside core unit modules. |
| **MIC-05** `MUST NOT` | Never call `.partial_cmp().unwrap()` on floats, and avoid raw `f32 == f32` for layout or dirty-check decisions. Use `f32::total_cmp`, sanitize external/input floats with `.is_finite()`, and apply explicit epsilon or pixel-snapping policies. | A single `NaN` panics sorting and poisons layout/spring math; IEEE 754 fractional-scale rounding jitter causes endless repaints. | Explicit checks against exact `0.0` or post-snapped integer pixels remain valid. |
| **MIC-06** `MUST NOT` | At protocol, parsing, allocation, and public API boundaries, do not use `as` for narrowing integer casts, signedness flips (`i32` <-> `u32`/`usize`), or unvalidated float-to-integer conversions. Use `From`, `TryFrom`, `.clamp()`, and `.round()`/`.floor()`. | Wayland protocols use `i32` while Rust buffers use `usize`/`u32`; casting `-5i32 as u32` silently wraps to `4_294_967_291`. | Within isolated, clamped numeric/geometry helpers where range is already guaranteed, concise casts remain acceptable without ceremony. |
| **MIC-07** `MUST` | Use `checked_mul` / `checked_add` for buffer sizes, strides, pixel counts, and memory allocation capacities (`width * height * bpp`). | Overflow wraps silently in release builds, risking undersized SHM/texture allocations or memory corruption across FFI. | Minor verbosity confined to allocation boundaries. |
| **MIC-08** `MUST NOT` | Avoid wildcard `_ =>` arms on internal domain `enum`s whose variants each require explicit handling. Use exhaustive struct destructuring (without `..`) in diffing, dirty-checking, and mapping functions. | Exhaustive matching is Rust's primary compile-time change safeguard: adding a variant or field immediately flags every site requiring updates. | Idiomatic `_ =>` remains welcome for sparse key/event filters, protocol wire decoders mapping unknown codes, external `#[non_exhaustive]` enums, and single-variant checks (`if let` / `matches!`). |
| **MIC-09** `SHOULD` | Follow module-qualified imports for free functions (`use std::fs; fs::read(...)`), direct imports for types and traits, and **MUST NOT** use glob imports (`use foo::*;`). | Call sites immediately reveal function origin during code review and prevent symbol collisions in large files. | Glob imports are allowed only in `#[cfg(test)]` or via the explicitly curated public prelude. |
| **MIC-10** `MUST` | Replace boolean parameter traps with two-variant enums, and omit trait bounds on `struct` definitions unless required for associated types (`T::Item`) or `Drop`. | Two-variant enums prevent swapped arguments at zero runtime cost; unnecessary `struct` bounds infect every downstream generic signature. | Structs faithfully mirroring OS/D-Bus snapshots may retain multiple boolean fields (`MECH-01`). |
| **MIC-11** `MUST` | Prefer flat `let ... else` and `let`-chains (`if let ... && ...`) over nested `if let`/`match` pyramids, and avoid cross-type variable shadowing in long functions. | Shallow control flow improves readability and early-exit clarity; avoiding cross-type shadowing prevents subtle type-confusion bugs across long scopes. | Same-type shadowing for narrow transformations (e.g., trimming/clamping at function entry) remains idiomatic. |
| **MIC-12** `MUST` | **MUST NOT** abuse `Deref` / `DerefMut` polymorphism to emulate OOP inheritance (implement `Deref` only for smart pointers and transparent wrappers). Use `#[expect(..., reason = "...")]` as the default for lint suppressions. | `Deref` polymorphism hides receiver types, breaks trait resolution expectations, and creates surprising APIs; `#[expect]` alerts automatically when a suppression becomes stale. | Use `#[allow(...)]` (paired with a justifying comment) strictly on `#[cfg(...)]` / feature-gated or macro-expanded code where lint triggers vary across build configurations. |
| **MIC-13** `SHOULD` | Climb the abstraction ladder in order: **Concrete Types -> Generics -> `dyn Trait`**. Restrict Typestate to short linear flows (use `enum` otherwise). Avoid weasel names (`Manager`, `Service`, `Helper`, `Util`). | Prevents OOP over-engineering, heterogeneous collection friction, and unfocused god-structs. | Across crate boundaries, `dyn Trait` may be preferred over generics to curb compile time and binary size. |

---

## 5. Memory, Ownership, & Performance (`PERF`)

| ID & Level | Rule | Rationale (Failure Prevented) | Trade-off / Exception |
|---|---|---|---|
| **PERF-01** `MUST` | Zero repeated heap allocations in per-frame hot paths (diff, layout, compose, render). Reuse scoped frame arenas and persistent scratch buffers via `.clear()`, **paired with explicit shrink thresholds** (`if buf.capacity() > MAX { buf.shrink_to(DEFAULT); }`). Never pin transient frame-arena slabs across frames from retained or memoized state. | Per-frame allocations at 60–180 Hz cause frame-time jitter; `.clear()` without a shrink bound or accidental slab pinning lets a single spike retain tens of megabytes permanently. | Normal allocations are preferred in cold paths (startup, config/asset load). |
| **PERF-02** `MUST` | Use `BTreeMap`/`IndexMap` (or explicit sorting) whenever iteration order affects layout, z-order, snapshots, or serialization. Keep `SipHash` for untrusted external keys; use fast non-cryptographic hashers or direct-indexed `Vec` for trusted internal IDs. | `std::collections::HashMap` randomizes iteration order per process, causing non-deterministic flicker and flaky tests; `SipHash` adds avoidable overhead to dense integer IDs. | Never replace `SipHash` on maps keyed by untrusted external input (HashDoS risk). |
| **PERF-03** `MUST` | Use the **non-generic inner function** pattern for non-trivial generic entry points (e.g., `pub fn load(p: impl AsRef<Path>)` delegates immediately to `fn load_inner(p: &Path)`). | Prevents monomorphization bloat, speeding up compilation and keeping instruction caches compact. | Unnecessary for tiny 1–5 line generic helpers. |
| **PERF-04** `MUST` | Use `Box<[T]>` (16 bytes) over `Vec<T>` (24 bytes) for fixed-size slices. Add static size assertions (`const { assert!(size_of::<Node>() <= 64); }`) on high-cardinality core types. Use `#[repr(C)]` (+ alignment checks) for FFI/GPU structs. | Prevents changes from silently bloating hot structs and guarantees deterministic ABI/shader memory layouts. | Apply static size assertions selectively to core types instantiated in high volume. |
| **PERF-05** `SHOULD` | Accept `&str`/`&[T]`/`&Path` for read-only parameters, owned `String`/`Vec<T>` when ownership is unconditionally required, and return `Cow<'a, str>` / `Cow<'a, [T]>` for transformations that usually leave input unchanged (e.g., unescaping or normalization). Write `Arc::clone(&x)` / `Rc::clone(&x)` explicitly. Avoid propagating complex lifetimes (`'a`) across application layers. Derive `Copy` only on small value-like types. | Avoids redundant allocations on the common path, visually distinguishes O(1) ref-count bumps from deep copies, avoids borrow-checker rigidity, and prevents hidden `memcpy` costs. | Outside hot paths, measured `.clone()` or shared immutable strings (`Arc<str>`) are healthier than pervasive lifetimes. |
| **PERF-06** `SHOULD` | Apply `#[inline]` selectively to small cross-crate hot-path functions (never spam `#[inline(always)]`), and mark error/panic paths `#[cold]` + `#[inline(never)]`. Prefer interior mutability in order: `Cell` -> `RefCell` -> `OnceLock`. | Over-inlining degrades compile times and I-cache; `Cell` carries zero runtime borrow-check overhead for `Copy` types. | `#[inline(always)]` requires benchmark and disassembly evidence. |
| **PERF-07** `MUST` | **No speculative optimization**: any optimization that degrades readability (`unsafe`, intricate bit-packing, custom allocators) must be backed by benchmark numbers (`criterion`, `perf`, or frame-time traces). | Speculative complexity inflates long-term maintenance cost without addressing real bottlenecks. | Routine hygiene (avoiding obvious redundant allocations) does not require a benchmark. |

---

## 6. Wayland & Display Domain Rules (`WAY`)

| ID & Level | Rule | Rationale (Failure Prevented) | Trade-off / Exception |
|---|---|---|---|
| **WAY-01** `MUST NOT` | Never block the Wayland/UI dispatch thread with heavy I/O, subprocesses, networking, or long computations. Offload to worker threads and wake the event loop via bounded channels or event-loop ping primitives. | Blocking Wayland dispatch prevents compositor ping responses, freezes input/rendering, and triggers unresponsive-client termination. | Brief synchronous reads during initial startup before entering the event loop are acceptable. |
| **WAY-02** `MUST` | Separate compositor-acknowledged **protocol state** from desired **domain state**. Treat compositor events (`configure`, `scale`, `closed`) as the source of truth. | Event ordering varies across Wayland compositors; desynchronized acks trigger fatal Wayland protocol errors that disconnect the client. | Requires an explicit reconciliation layer between desired and acknowledged state. |
| **WAY-03** `MUST` | Batch all surface state changes (buffer, damage, input/opaque regions, layer-shell anchors, blur/color state) atomically before `wl_surface.commit`, and pace animations exclusively via `wl_surface.frame` callbacks. Reset stalled frame-callback pending states on `configure`, scale changes, and output hotplug; treat compositor `layer-surface::closed` as tearing down only that surface (and child popups), never as an application exit request. | Wayland uses double-buffered atomic commits; partial commits flicker/tear, fixed timers burn CPU/GPU while occluded, stale `frame_pending` flags deadlock rendering after DPMS/mode switches, and monitor re-trains emit `layer-surface::closed` without intending app exit. | Non-visual internal timers do not require frame callbacks. |
| **WAY-04** `MUST` | Handle dynamic multi-output (`wl_output`) and `wl_seat` hotplug lifecycles cleanly, including per-output and per-seat cache/proxy cleanup on release. | Unplugging external displays or disconnecting Bluetooth input devices causes panics or zombie state if initial IDs are assumed permanent. | Requires explicit teardown paths for output- and seat-keyed caches. |
| **WAY-05** `MUST` | Reset all pressed key states, key-repeat timers, and pointer/touch button states immediately upon `leave` or `cancel` events. Emit pending `on_leave` and `on_blur` transitions uniformly on element unmount, hide, input-disable, and surface teardown, and guard stationary-pointer hover re-evaluation after layout shifts with bounded anti-oscillation caps. | Prevents stuck-key, stuck-drag, and ghost-hover bugs across focus transitions, dynamic UI changes, and compositor surface teardown without triggering infinite hover/relayout loops. | No exception. |
| **WAY-06** `MUST` | Seat-exclusive or single-owner Wayland protocols (e.g., `zwp_input_method_v2`) must be **lazily acquired** only while actively subscribed and destroyed immediately on unsubscribe or seat removal. | Compositors permit only one active object per seat; eager binding hijacks the system slot for unrelated applications. | Binding the manager global solely to probe capability is permitted as long as per-seat acquisition is deferred. |
| **WAY-07** `MUST` | Every runtime cache (font glyph atlases, mmapped fallback fonts, decoded images, GPU textures, icons, layout caches) must enforce a bounded capacity, an explicit eviction/reclamation policy (LRU or frame-generation), and respond to memory-pressure trimming. | Long-lived desktop overlays run continuously for days; unbounded caches or un-reclaimed fallback font mmaps create slow OOM leaks. | Tiny fixed-size static caches (< 32 constant entries) are exempt. |
| **WAY-08** `MUST` | Implement explicit capability negotiation and graceful degradation: mandatory core protocols fail fast with clear errors; optional extensions (`wp_fractional_scale_v1`, `wp_viewporter`, etc.) fall back safely without panicking. | Extension support varies widely across Linux Wayland compositors. | Document required vs. optional protocols in `docs/wayland.md`. |
| **WAY-09** `MUST` | Enforce **SHM `memfd` anti-`SIGBUS` and surface-backend isolation**: never `ftruncate`-shrink a `memfd` that may still be mapped by the compositor (close without truncating); tag buffer slots with generation IDs so stale `wl_buffer.release` events cannot recycle active slots; never fall back to `wl_shm` on a `wl_surface` already bound to a GPU swapchain; and always destroy GPU surface targets before destroying their `wl_surface`. | Truncating a mapped `memfd` kills the compositor with `SIGBUS`; un-tagged releases corrupt active buffers; mixing GPU swapchains and `wl_shm` on one `wl_surface` or dropping `wl_surface` before the GPU swapchain triggers protocol errors or driver segfaults. | No exception. |

---

## 7. D-Bus, System Telemetry, Audio, & External Providers (`PROV`)

| ID & Level | Rule | Rationale (Failure Prevented) | Trade-off / Exception |
|---|---|---|---|
| **PROV-01** `MUST` | Use shared D-Bus worker, bus-connection, and stop-signal primitives consistently across all D-Bus integrations. Bound all blocking queries and cold bus connects with explicit deadlines, and perform remote teardown (`UnregisterAgent`, `Session.Close`, `Release`) fire-and-forget (`NoReplyExpected`) rather than waiting on synchronous replies. | Guarantees uniform non-blocking shutdown, prevents 25-second D-Bus timeout stalls during worker unsubscribe, and avoids ad-hoc per-service loops. | Interactive agents may layer custom object servers and reply slots on top of the shared worker primitive. |
| **PROV-02** `MUST` | Prevent D-Bus call storms and unbounded fan-out: drain queued signal bursts before re-snapshotting, bound concurrent queries (e.g., bounded concurrency pool), cap enumerated object lists with hard `.take(N)` limits, and distinguish idempotent deduplication (*skip-if-active* for scans/queries) from latest-wins coalescing (*replace-queued* for sliders/setters). | Rapid signal bursts (Wi-Fi scans, property floods) cause call storms and OOMs, while applying skip-if-active deduplication to continuous setters silently drops final slider values. | Caps must comfortably cover real desktop hardware (e.g., 64–256 items) and be documented. |
| **PROV-03** `MUST` | Interactive D-Bus agents (Bluetooth, Wi-Fi, network secrets, Polkit) must watch `NameOwnerChanged` to re-register cleanly after daemon restarts, cancel/resolve all pending reply slots on `Cancel`, `Release`, owner loss, or `Drop`, isolate connections or intercept `Cancel`/`Release` on raw streams to avoid `ObjectServer` reply deadlocks, and return official typed D-Bus wire error names. | Prevents permanently wedged async waits, `ObjectServer` serialization deadlocks, unrecognized wire error strings, and broken pairing/auth prompts after daemon restarts. | No exception. |
| **PROV-04** `MUST` | Detect active system daemons via `org.freedesktop.DBus.ListNames` without triggering D-Bus auto-activation, and respect coexistence precedence when multiple daemons manage overlapping hardware. | Avoids accidentally starting disabled system daemons and prevents conflicting state mutations between coexisting daemons. | Explicit user-initiated actions on a chosen client may contact that daemon directly. |
| **PROV-05** `MUST NOT` | Never spawn external CLI subprocesses (`nvidia-smi`, `df`, `lsblk`, `nmcli`, etc.) for system telemetry. Read `/proc`, `/sys`, `efivars`, or OS syscalls directly, preferring authoritative kernel/graph metadata over brittle name heuristics and degrading cleanly to `None`/default in containers, sandboxes, or non-EFI systems. | Subprocess spawning adds fork/exec latency, brittle locale/output parsing, PATH security risks, and external binary dependencies; string heuristics misclassify hardware. | Explicit user-initiated application launching is a user action, not telemetry. |
| **PROV-06** `MUST` | Exclude virtual, pseudo, and network filesystems (`proc`, `sysfs`, `tmpfs`, `nfs`, `nfs4`, `cifs`, `smb3`, `fuse.sshfs`, etc.) before invoking `statvfs` or disk probing. | Polling unreachable remote mounts blocks kernel syscalls indefinitely and stalls sampler threads. | Local physical and loop storage filesystems remain included. |
| **PROV-07** `MUST` | Enforce **real-time audio safety and passive monitor discipline**: `MUST NOT` perform heap allocations, blocking mutex locks, or blocking I/O inside real-time audio callbacks; mark capture/monitor streams passive (`node.passive = true` / `DONT_INHIBIT_AUTO_SUSPEND`) so hardware sinks can suspend and switch sample rates freely; follow native graph sample rates and dynamic quantums; and cork or close idle playback streams (`MECH-04`). | Allocating or locking on an RT audio thread causes audible xruns and priority inversion; active monitor streams and un-corked playback streams pin DAC sample rates and prevent power-saving audio suspend; fixed-size quantum buffers glitch on large quantums. | Offload stream processing to non-RT async mainloop threads where the audio backend supports it. |

---

## 8. `unsafe`, FFI, OS Resources, & `Drop` Semantics (`SAFE`)

| ID & Level | Rule | Rationale (Failure Prevented) | Trade-off / Exception |
|---|---|---|---|
| **SAFE-01** `MUST` | Isolate all `unsafe` code inside narrow, audited modules. Prefer one `unsafe` operation per block, wrap `unsafe` operations explicitly inside `unsafe fn`, declare FFI blocks as `unsafe extern`, and mark unsafe attributes explicitly (`#[unsafe(no_mangle)]`, `#[unsafe(export_name = "...")]`, `#[unsafe(link_section = "...")]`). Require two-sided docs: `/// # Safety` on every `unsafe fn` and `// SAFETY:` directly above every `unsafe` block. | Soundness bugs trigger Undefined Behavior that LLVM can exploit far from the bug site; explicit unsafe boundaries keep audits unambiguous and localized. | Tightly coupled FFI calls may share a block only when each operation is individually justified in `// SAFETY:`. |
| **SAFE-02** `MUST` | Inside `unsafe` code, construct raw pointers with `&raw const` / `&raw mut` instead of casting references (`&x as *const _` / `&mut x as *mut _`). | Casting through `&` or `&mut` asserts reference validity, alignment, and aliasing invariants that can trigger immediate UB on uninitialized, packed, or aliased memory. | Safe-to-raw casts from already-valid Rust references in safe wrapper APIs remain acceptable where reference invariants already hold. |
| **SAFE-03** `MUST NOT` | **Never declare `static mut`** or form references to mutable statics; use atomics (`Atomic*`), `OnceLock`, `Mutex`, or encapsulated interior-mutability primitives. **Never mutate process environment variables** (`std::env::set_var`, `std::env::remove_var`) in library code or multi-threaded tests; inject environment values or directory paths explicitly instead. | References to `static mut` easily cause data-race and aliasing UB; mutating process environment variables races with C/OS `getenv` calls on other threads (Undefined Behavior on POSIX). | Single-threaded standalone process setup before spawning any thread is the only valid place for OS environment mutation (outside library code). |
| **SAFE-04** `MUST` | Use I/O Safety types (`OwnedFd`, `BorrowedFd` from `std::os::fd`). Never pass raw `RawFd` (`i32`) across internal Rust APIs. | Raw file descriptors invite double-close (closing another thread's newly allocated FD), use-after-close, and FD leaks. | Convert to/from `RawFd` strictly at the outermost C FFI boundary. |
| **SAFE-05** `MUST` | On structs owning interdependent Wayland/GPU/SHM resources, declare child resources **above** parent resources and add an explicit `// DROP ORDER MATTERS: ...` comment. | Rust drops fields top-to-bottom; dropping a parent handle before child handles can segfault C drivers on teardown. | Use `ManuallyDrop` with explicit teardown in `Drop` when release order is dynamic. |
| **SAFE-06** `MUST NOT` | Never `panic!` inside `impl Drop`, and never rely solely on `Drop` for critical flushes, commits, or protocol teardown without an explicit `close`/`shutdown` method. Never rely on implicit temporary drop ordering across `if let`/`else` branches or block tail expressions when holding guards or resources—bind and drop explicitly. | Panicking during unwinding aborts the process immediately; `Drop` cannot return `Result` and is not guaranteed to run (`mem::forget`, crash); prompt temporary drops in `if let` and tail expressions can change guard release timing unexpectedly. | Log teardown failures via `tracing::warn!`/`error!` inside `Drop`. |
| **SAFE-07** `MUST` | Run **Miri** in CI on all pure-Rust (non-FFI) unit tests exercising `unsafe` modules (custom arenas, buffers, rings). | Human `// SAFETY:` proofs can still violate Stacked/Tree Borrows aliasing or read uninitialized padding; Miri catches deterministic UB automatically. | External C FFI cannot run under Miri; isolate memory logic into pure-Rust tests and test FFI boundaries with sanitizers where applicable. |

---

## 9. Concurrency & Worker Lifecycle (`CONC`)

| ID & Level | Rule | Rationale (Failure Prevented) | Trade-off / Exception |
|---|---|---|---|
| **CONC-01** `MUST` | Default to **bounded channels** or coalescing slots with an explicit backpressure policy (*skip-if-active* for idempotent work, *coalesce latest-wins* for continuous setters, *drop oldest*, or *block producer*). | High-frequency producers (1000 Hz pointers, noisy IPC streams, rapid slider drags) feeding a slower consumer turn unbounded channels into OOM leaks or drop final state updates if coalescing semantics are mismatched. | Low-frequency control channels strictly bounded by entity count (e.g., shutdown signals) are exempt. |
| **CONC-02** `MUST` | Enforce structured concurrency with **non-blocking UI teardown**: never spawn unmanaged fire-and-forget threads; every worker must have an explicit stop signal and retire cleanly without stalling the UI/Wayland thread. Repeating timers must be **suspend-safe**, advancing across monotonic clock jumps in $O(1)$ rather than looping per missed tick. | Prevents zombie threads, UI stalls during rapid subscription churn, and CPU freeze loops after system resume from suspend. | Requires explicit ownership handles on worker-managing types and clean shutdown draining. |
| **CONC-03** `MUST` | Minimize lock critical sections via explicit short `{ ... }` blocks or `drop(guard)`. Never hold a lock across a block tail expression, external callback, or `.await` point. Document lock ordering whenever multiple locks can be acquired. Enforce a uniform **`PoisonError` policy** on `std::sync::Mutex`: never call `.lock().unwrap()`; either recover via a single documented helper/policy when guarded invariants remain sound or use an unpoisoned lock primitive consistently. | Callbacks under lock cause re-entrant deadlocks; holding `std::sync::Mutex` across `.await` stalls executor workers; ad-hoc poison handling mixes silent corruption risks with surprise panics. | Extract or clone minimal data out of the lock before running callbacks or returning complex expressions. |
| **CONC-04** `MUST` | In async worker threads, audit **cancellation safety** at every suspension point inside cancellable combinators (stop races, timeouts) and never run unbounded blocking I/O inside an async multiplexer shared with cancellation watchers. | Dropped futures leave partially mutated state corrupted; blocking calls delay shutdown responsiveness. | Dedicated blocking sampler threads use timed condition waits instead of an async executor. |

---

## 10. Input Security, Secrets, Macros, & Supply Chain (`SEC`)

| ID & Level | Rule | Rationale (Failure Prevented) | Trade-off / Exception |
|---|---|---|---|
| **SEC-01** `MUST` | Enforce hard resource caps on all external/untrusted inputs (image dimensions, DnD pipe payloads, control socket messages, XDG/config recursion depth, D-Bus object lists). | Prevents uncatchable stack-overflow aborts and OOM exhaustion from malformed files, images, or IPC payloads. | Document hard caps clearly and expose safe configuration knobs where useful. |
| **SEC-02** `MUST` | Enforce a strict dependency budget via `cargo-deny` (RUSTSEC advisories, license compatibility, duplicate major versions) and `cargo-machete`. Do not add a new crate for ~20 lines of straightforward code. | Uncontrolled transitive dependencies inflate compile times, binary size, and supply-chain exposure. | Always prefer mature, audited crates for real cryptography, complex parsing (Unicode, fonts, image codecs), and OS/Wayland/D-Bus protocols. |
| **SEC-03** `MUST` | Treat macros as a last resort: **Functions/Traits -> `macro_rules!` -> `proc_macro`**. Confine `proc_macro` dependencies strictly to crates that require them. | Proc-macros compile serially for the host, degrade compiler diagnostics, and slow down `rust-analyzer`. | Standard derives (`Debug`, `Clone`, `PartialEq`) and boundary derives (`thiserror`, D-Bus derives, optional `serde`) are acceptable when cleanly scoped. |
| **SEC-04** `MUST` | Enforce **secret hygiene, zeroization, and clipboard privacy**: volatile-zeroize sensitive buffers (passwords, PAM responses, auth tokens, key material) before `Drop`; redact secrets in `Debug` (omit `Display`) and never log secrets, tokens, or sensitive clipboard payloads via `tracing`; default clipboard monitors to privacy-safe handling (never invoke `offer.receive()` on password-manager or concealed offers unless explicitly opted in). | Prevents credentials from lingering in freed heap memory, leaking into terminal/journal logs, or being silently harvested by desktop clipboard watchers. | Explicit opt-in policies (e.g., reading concealed payloads when requested by a user-authorized vault tool) must remain clearly named and preserve sensitivity metadata. |
| **SEC-05** `MUST` | Enforce **local IPC peer authentication and `CLOEXEC` FD hygiene**: verify same-user peer credentials (`SO_PEERCRED`) and reject relative `XDG_RUNTIME_DIR` paths on Unix control sockets, and open every internal file descriptor with `CLOEXEC` so descriptors never leak across `exec` into spawned child processes. | Prevents unauthorized local users or path-traversal setups from injecting control commands and prevents launched applications from inheriting Wayland, SHM, D-Bus, or pipe FDs. | Explicit FD handoff to a child process must dup/clear `CLOEXEC` deliberately on the exact handed-off descriptor only. |

---

## 11. Testing, Benchmarks, & Lifecycle (`LIFE`)

| ID & Level | Rule | Rationale (Failure Prevented) | Trade-off / Exception |
|---|---|---|---|
| **LIFE-01** `MUST` | Consolidate integration tests per crate into a **single integration test binary** (`tests/integration/main.rs`) organized into domain submodules rather than many top-level `tests/*.rs` files. | Each top-level file in `tests/` compiles and links as a separate executable, multiplying link time and disk usage across large codebases. | Separate binaries are justified only for tests requiring distinct feature matrices or process-level isolation. |
| **LIFE-02** `MUST` | Keep layout, reconciliation, input controllers, and parsers headlessly and deterministically testable in CI. **MUST NOT** use `thread::sleep` for synchronization/animation timing or mutate process environment variables (`SAFE-03`) in tests—inject virtual clocks, test directories, and deterministic probes. | Wall-clock sleeps, live compositor dependencies, and global env mutations produce slow, flaky, or unsound parallel test runs. | Optional end-to-end compositor smoke suites run as a separate workflow job. |
| **LIFE-03** `SHOULD` | Use property-based testing (`proptest`) for geometry/layout/units and fuzzing (`cargo-fuzz`) on external parsers (assets, IPC, XDG/URI/MIME, text). | Catches boundary inputs (`0`, `u32::MAX`, `NaN`, fractional scales, arbitrary UTF-8, malformed headers) that example-based tests miss. | Cap `proptest` case counts in PR CI for speed; run extended fuzzing on scheduled builds. |
| **LIFE-04** `SHOULD` | Record major irreversible architectural decisions in `docs/adr/` (1 page per ADR) and define explicit compatibility/versioning rules for control socket / IPC protocols. | Prevents re-litigating settled architectural decisions and protects downstream consumers across upgrades. | Reserve ADRs for high-cost decisions (crate boundaries, renderer, threading, public API contracts). |
| **LIFE-05** `SHOULD` | Optimize build iteration speed using a fast linker (`lld`/`mold`), build caching (`sccache`), and `[profile.dev.package."*"] opt-level = 2` for heavy codec/rendering dependencies. | Keeps edit-compile-test feedback fast at scale. | Slightly longer initial clean build in exchange for fast incremental builds and smooth debug rendering. |

---

## 12. Preferred vs. Forbidden Patterns

```rust
// GOOD (MIC-06, MIC-07): Safe Wayland i32 -> usize conversion & overflow-checked buffer size
let width = usize::try_from(logical_w).map_err(Error::invalid_dimension)?;
let height = usize::try_from(logical_h).map_err(Error::invalid_dimension)?;
let byte_len = width
    .checked_mul(height)
    .and_then(|px| px.checked_mul(4))
    .ok_or(Error::buffer_overflow())?;

// BAD: Silent negative wrap and release-mode overflow wrap
let byte_len = (logical_w as usize) * (logical_h as usize) * 4;
```

```rust
// GOOD (ERR-02, ERR-03): Compact opaque error preserving std::error::Error::source
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    NotAvailable,
    PermissionDenied,
    OperationFailed,
}

#[derive(Debug)]
pub struct Error {
    inner: Box<ErrorInner>,
}

#[derive(Debug)]
struct ErrorInner {
    kind: ErrorKind,
    context: Cow<'static, str>,
    source: Option<Box<dyn std::error::Error + Send + Sync + 'static>>,
}

const _: () = {
    assert!(size_of::<Error>() <= 16);
};
```

```rust
// GOOD (API-08): Precise RPIT lifetime capturing avoids borrowing unrelated inputs
pub fn visible_entries<'a>(
    entries: &'a [Entry],
    filter_prefix: &str,
) -> impl Iterator<Item = &'a Entry> + use<'a> {
    let owned_prefix = filter_prefix.to_owned();
    entries
        .iter()
        .filter(move |entry| entry.name.starts_with(&owned_prefix))
}
```

```rust
// GOOD (PERF-05, MIC-11): Zero-alloc common path with Cow & flat let-chains
pub fn unescape_field(input: &str) -> Cow<'_, str> {
    if !input.contains('\\') {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    // perform unescaping into `out`
    Cow::Owned(out)
}

if let Some(node) = tree.get(id)
    && node.is_visible()
    && let Some(bounds) = node.bounds()
{
    handle_visible(bounds);
}
```

```rust
// GOOD (SEC-04): Redacted Debug (no Display) + volatile zeroization on Drop
pub struct SecretToken(Vec<u8>);

impl std::fmt::Debug for SecretToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretToken(<redacted>)")
    }
}

impl Drop for SecretToken {
    fn drop(&mut self) {
        for byte in &mut self.0 {
            // SAFETY: `byte` is a valid, aligned, uniquely borrowed mutable reference.
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }
}
```

```rust
// GOOD (CONC-03): Explicit short lock scope, uniform poison policy, no lock across callbacks
fn take_next_job(queue: &Mutex<VecDeque<Job>>) -> Option<Job> {
    let mut guard = lock_recover(queue);
    let job = guard.pop_front();
    drop(guard);
    job
}

fn lock_recover<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
```

```rust
// GOOD (SAFE-02, SAFE-05, API-07): &raw mut, explicit drop order, and static Send/Sync check
let mut uninit = MaybeUninit::<RawHeader>::uninit();
let ptr = uninit.as_mut_ptr();
// Or for an existing local:
let raw_ptr = &raw mut header;

struct SurfaceHandle {
    // DROP ORDER MATTERS: child GPU target & buffer must be destroyed before wl_surface and display.
    gpu_target: Option<GpuSurfaceTarget>,
    buffer: SurfaceBuffer,
    surface: WlSurface,
    display: Arc<DisplayHandle>,
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Snapshot>();
};
```

```rust
// GOOD (PERF-03, MIC-12): Non-generic inner function & tracked #[expect]
pub fn load_asset(path: impl AsRef<Path>) -> Result<DecodedImage> {
    load_asset_inner(path.as_ref())
}

fn load_asset_inner(path: &Path) -> Result<DecodedImage> {
    // implementation
    todo!()
}

let shared_atlas = Arc::clone(&self.glyph_atlas);

#[expect(clippy::float_cmp, reason = "exact sentinel check against normalized 0.0")]
if progress == 0.0 {
    return start.clone();
}
```

---

## 13. Automated Enforcement Baseline

### Tier 1 — Enforced Globally in `Cargo.toml` (`-D warnings` in CI)

High-signal lints with minimal false positives, configured in `[workspace.lints]` (inherited via `[lints] workspace = true`) or root `[lints]`:

```toml
[workspace.lints.rust]
unsafe_op_in_unsafe_fn = "deny"
unsafe_attr_outside_unsafe = "deny"
static_mut_refs = "deny"
unused_must_use = "deny"
missing_debug_implementations = "warn"
unreachable_pub = "warn"
elided_lifetimes_in_paths = "warn"

[workspace.lints.clippy]
all = { level = "warn", priority = -1 }
correctness = { level = "deny", priority = -1 }

# Safety, Panics, & Resource Hygiene (ARCH-03, ERR, SAFE, CONC)
undocumented_unsafe_blocks = "deny"
await_holding_lock = "deny"
multiple_unsafe_ops_per_block = "warn"
unwrap_used = "warn"
panic_in_result_fn = "warn"
mem_forget = "warn"
exit = "warn"
rc_mutex = "warn"

# Numeric & Float Hygiene (MIC-05, MIC-06)
cast_lossless = "warn"
float_cmp = "warn"

# Memory, Ownership, & Performance (ERR-03, PERF)
result_large_err = "warn"
large_enum_variant = "warn"
large_types_passed_by_value = "warn"
trivially_copy_pass_by_ref = "warn"
clone_on_ref_ptr = "warn"
redundant_clone = "warn"
implicit_clone = "warn"
inefficient_to_string = "warn"
needless_collect = "warn"

# Layout, Readability, & Library Hygiene (ARCH-07, ERR-06, MIC-08..12)
mod_module_files = "warn"
wildcard_imports = "warn"
rest_pat_in_fully_bound_structs = "warn"
fn_params_excessive_bools = "warn"
manual_let_else = "warn"
dbg_macro = "warn"
todo = "warn"
unimplemented = "warn"
print_stdout = "warn"
print_stderr = "warn"
```

Companion `clippy.toml` at repository root (keeps production strict while keeping tests ergonomic and automating `SAFE-03` environment-mutation bans):

```toml
allow-unwrap-in-tests = true
allow-expect-in-tests = true
allow-indexing-slicing-in-tests = true
allow-print-in-tests = true
allow-dbg-in-tests = true

disallowed-methods = [
    { path = "std::env::set_var", reason = "SAFE-03: mutating process env is UB with concurrent getenv; inject config/dirs explicitly" },
    { path = "std::env::remove_var", reason = "SAFE-03: mutating process env is UB with concurrent getenv; inject config/dirs explicitly" },
]
```

> **Note on `large_types_passed_by_value` & builder APIs**: Keep owned-chaining builders (e.g., elements, surfaces) compact by boxing cold payloads (`PERF-04`). Only tune `pass-by-value-size-limit` in `clippy.toml` with an explicit justification comment if a hot builder intentionally exceeds Clippy's default threshold after boxing cold fields.

### Tier 2 — Boundary & Periodic Audit Lints

Restriction lints that are high-value at untrusted/protocol/allocation boundaries (`MIC-01`, `MIC-06`, `MIC-08`, `MIC-12`) but noisy in dense geometry/layout math or `#[cfg]`-heavy modules. Enable selectively at module scope (`#![warn(...)]`) on parsers, protocol decoders, and allocators, or run periodically during audits:

* `clippy::indexing_slicing`
* `clippy::cast_possible_truncation`
* `clippy::cast_sign_loss`
* `clippy::cast_possible_wrap`
* `clippy::wildcard_enum_match_arm`
* `clippy::allow_attributes`
