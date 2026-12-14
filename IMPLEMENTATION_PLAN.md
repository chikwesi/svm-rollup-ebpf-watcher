# Implementation plan

**Progress (2026-12-15): all phases built and verified, submission documents added.**
`cargo xtask verify` passes (31 tests: rollup incl. HTTP API, collector, xtask,
settlement program in LiteSVM); a full normal-load run produces all seven metrics
with 0 lost events; measurement costs +0.8%. Every user story is mapped to its
evidence in `README.md`. Deviations and fixes are in `DECISIONS.md` (restructured to
the course's decision format). The submission set also has
`docs/architecture.md` (diagram and flows), `docs/presentation.md`, `DEMO.md`,
`LICENSE`, and the `cargo xtask demo` task.

Handoff document for building the capstone. Read this first, then:

1. `CAPSTONE.md` — the idea, metrics and stack.
2. `docs/user-stories.md` — what the first version must do; every rule is a test.
3. `architecture/workspace.dsl` — the parts, their technologies and the flows.

If this plan and those documents disagree, the user stories win, then the
architecture. Do not reopen decisions listed in `docs/user-stories.md`
("Decisions"); ask the author instead.

**Load the `rust-patterns` skill before writing Rust**, and keep its review
checklist. The patterns this project leans on are: the single-owner actor (the
sequencer owns the state; the HTTP handlers send messages with a `oneshot` reply),
one error enum per boundary mapped to HTTP status codes in one place, enums that
make illegal states unrepresentable, newtypes for lamports and durations, traits
defined by the consumer for anything that must be swapped or tested, `Drop` for
cleanup in tests and tasks, and tests named after the rules in
`docs/user-stories.md` asserting exact lamports.

**Shape to follow from the sample** (read `../Basic_Rollup`, write your own code):
the six-phase transaction path decode → validate → load → budget → process →
commit, one method per phase; the SVM set up once in the constructor with the
Agave crates pinned to one version; the store implementing
`TransactionProcessingCallback`; `cargo xtask` with `verify` as the gate; and
`Agave:` comments with version-pinned links wherever you stand in for validator
code.

## Context in one paragraph

A **new** SVM rollup for SOL transfers (not a copy of `../Basic_Rollup`; read it for
ideas only), with an Anchor settlement program on Surfpool, plus eBPF probes that
measure seven metrics per run and write a Firefox Profiler trace and a summary.
Everything runs inside the Lima VM `default` (Linux 7.3, aarch64, 4 CPUs, 4 GiB).
Settlement follows the sample design: wallets join by locking SOL at the same
address into a shared treasury, and the sequencer pays the final balance back when a
wallet leaves (`../Basic_Rollup/docs/settlement-decisions.md`).

## Ground rules for the implementer

- Work inside `rollup-observability-capstone/`. Never edit `../Basic_Rollup`,
  `../agave-repo` or `../xdp-frame-demo`.
- Do not copy code from `Basic_Rollup`. Reading it to learn how the Agave SVM
  crates are wired is fine; write your own.
- Pin every crate version in `Cargo.toml`; commit `Cargo.lock`. When you choose a
  version marked *Undecided* in the architecture, update `architecture/workspace.dsl`
  (technology string, drop the `Undecided` tag) and log it in `DECISIONS.md`.
- Every phase ends with its checks passing. Do not start the next phase with a red
  build.
- The eBPF probes observe only: no XDP, no dropping, no rewriting traffic.
- Keep the rollup unprivileged. Only the collector loads eBPF.
- Every significant choice goes into `DECISIONS.md` (decision, options, choice,
  reason, cost). The course requires this file.

## Versions

| Item | Version | Status |
|---|---|---|
| Rust (Lima VM) | 1.100.1 | installed |
| Anchor (`anchor-lang`, CLI) | 1.2.2 | decided; CLI on the Mac is 1.1.2, install 1.2.2 in the VM with `avm` |
| Surfpool | latest Linux aarch64 release | decided; **not yet installed in the VM** (1.2.1 is on the Mac) |
| LiteSVM | 0.18.x (latest stable at writing: 0.18.4) | proposed, confirm when adding |
| Agave SVM crates | 4.4.1 as in `Basic_Rollup`, or latest stable (`solana-svm` 4.5.0 at writing) | **Undecided**: pick one, all Agave crates at the same version |
| aya / aya-ebpf / aya-log | latest stable (0.16.0 / 0.3.0 / 0.4.0 at writing) | proposed, confirm when adding |
| HTTP server | axum 0.8.x | proposed |
| HTTP client | reqwest | proposed |

## Target layout

```
rollup-observability-capstone/
  Cargo.toml                  workspace
  Anchor.toml
  DECISIONS.md
  README.md
  programs/settlement/        Anchor program
  rollup/                     the rollup server (API, sequencer, state, settler)
  client/                     wallet client: join, pay, check, leave, run
  probes/                     eBPF programs (aya-ebpf, no_std)
  probes-common/              types shared between probes and collector
  collector/                  loads probes, reads events, writes results
  xtask/                      build, test and run tasks
  runs/                       results, one folder per run (git-ignored)
  architecture/  docs/        already written
```

## Phases

Each phase lists its work, then **Done when** (checks you must run and show).

### Phase 0 — Environment in the Lima VM

- Install in the VM: Solana CLI (for `cargo build-sbf`), `avm` + Anchor 1.2.2,
  Surfpool, `bpf-linker`, nightly toolchain with `rust-src` (needed by aya),
  `bpftool`. Write the steps to `README.md` as you go.
- Create the Cargo workspace skeleton above with empty crates and `xtask`.
- Mount: the project is under the Mac home folder, which Lima mounts; confirm the
  path is writable from the VM.

**Done when:** in the VM, `anchor --version` prints 1.2.2, `surfpool --version`
works, `cargo build --workspace` succeeds, and `sudo bpftool prog list` runs.

### Phase 1 — Settlement program

Instructions and accounts exactly as in `components-settlement`:

- `initialize(sequencer)` — once; creates Config (sequencer key) and Treasury PDAs.
- `commit` — wallet signs together with a System `Assign` to the program; moves
  lamports above the empty-account rent reserve to the Treasury; creates the
  wallet's Commitment PDA. Fee payer is a separate System-owned wallet.
- `exit(wallet, final_balance)` — only the Config's sequencer may sign; checks
  Commitment, wallet identity and ownership, Treasury balance; pays
  `final_balance` to the wallet, assigns it back to System, closes Commitment.

Tests with LiteSVM, one per rule in the user stories:

- initialize twice fails; first setup stays;
- commit moves exactly balance − 650,240 lamports; a second commit fails;
- exit by a non-sequencer fails before any lamports move;
- exit with more than the treasury holds fails;
- after exit the wallet is System-owned with reserve + final balance;
- a wallet cannot be paid out twice.

**Done when:** `cargo build-sbf` (or `anchor build`) succeeds and all LiteSVM tests
pass.

### Phase 2 — Rollup core (no settlement, no probes)

- `State`: in-memory map of joined wallets → lamports, and receipts by signature,
  behind a `Mutex`.
- `Sequencer`: decode → validate → execute (Agave SVM) → commit, one transfer at a
  time. Only System `Transfer` instructions. Fee 5,000 lamports per signature.
  Replays refused (409-style), malformed refused (400-style), fee not coverable
  refused (422-style). A failed transfer pays its fee and changes nothing else.
- `HTTP API` (axum): submit transfer, get latest blockhash, get account, get
  transaction, leave (stub until phase 4). Response returns the receipt when
  executed.
- For now, a test-only way to add joined wallets with balances.

**Marker functions (decided; the measurement depends on them).** In the sequencer
and settler, add empty functions the probes attach to, called at the start and end
of each step with the transaction signature:

```rust
#[no_mangle]
#[inline(never)]
pub extern "C" fn rollup_mark_begin(step: u32, sig: *const u8 /* 64 bytes */) {
    std::hint::black_box((step, sig));
}
#[no_mangle]
#[inline(never)]
pub extern "C" fn rollup_mark_end(step: u32, sig: *const u8) {
    std::hint::black_box((step, sig));
}
```

Steps: 1 decode, 2 validate, 3 execute, 4 commit, 5 settle. Keep them in release
builds (check with `nm` that the symbols survive LTO).

Tests: the Alice/Bob example from the user stories with exact balances; replay;
malformed; payer or receiver not joined; failed transfer keeps only its fee.

**Done when:** `cargo test -p rollup` passes; `nm target/release/rollup | grep
rollup_mark_` shows both symbols.

### Phase 3 — Wallet client

Commands: `join`, `pay`, `check` (signature or balance), `leave`, and `run`.

- `join` builds the `Assign` + `commit` transaction and sends it to Surfpool; then
  tells the rollup to load the committed wallet (rollup pulls its balance from the
  chain on first use, only if a Commitment exists).
- `run`: the normal-load scenario from the user stories — create and fund 10
  wallets, join all, 1,200 transfers at 20 per second between random pairs for 60
  seconds, all leave. Records settings, start/end times and per-transfer client
  latency (used for the measurement-cost check in phase 7).

**Done when:** the user-story examples work by hand against a running rollup.

### Phase 4 — Settlement end to end on Surfpool

- `Settler`: on leave, read the final balance, send `exit` signed by the sequencer
  key with the fee payer paying, wait for confirmation, then remove the wallet.
  On failure or timeout: keep the wallet, report the error, allow retry.
- Settlement step marker (step 5) wraps the RPC round trip.
- `cargo xtask settlement`: start Surfpool, deploy the program, initialize, two
  wallets join, one pays the other, receiver leaves first, payer leaves later.
  Check owners and exact lamports on the chain after each step, including every
  fee. Also show the refusals: unjoined transfer, unjoined leave, unauthorized exit.

**Done when:** `cargo xtask settlement` passes from a clean VM state.

### Phase 5 — eBPF probes and collector

Probes (aya-ebpf), each mapped to a metric:

| Metric | Probe |
|---|---|
| 1 Ingress | TC ingress classifier on the loopback/interface used, returns OK always; counts packets, bytes, drops in a map |
| 2 Kernel queue delay | timestamp when data is queued on the rollup's socket (e.g. `tcp_rcv_established` / `sock_def_readable`) to when the rollup reads it (`tcp_recvmsg`) |
| 3 Step latency | uprobes on `rollup_mark_begin` / `rollup_mark_end` |
| 4 Off-CPU | `sched_switch` for the rollup's PID: time switched out until switched in |
| 5 CPU wait | `sched_wakeup` → `sched_switch` in, for the rollup's PID |
| 6 Settlement round trip | step 5 markers (plus optional `tcp_sendmsg`/`tcp_recvmsg` on the Surfpool connection) |
| 7 TCP health | `tcp_retransmit_skb` tracepoint, counts and instants |

- Filter by the rollup's PID (passed by the collector) so other processes are not
  recorded.
- Events go to one ring buffer; lost events are counted (output must say
  "incomplete", never silently 0).
- Collector: loads and attaches probes, reads events, matches by signature and
  thread, writes `runs/<date-time>/trace.json` and `summary.json`.

**Done when:** a short run produces events for all seven metrics; `sudo` is only
needed for the collector, not the rollup.

### Phase 6 — Output files

- `trace.json`: Chrome Trace Event Format, `{"traceEvents": [...]}`. Use `X`
  (complete) events for steps, off-CPU and CPU wait on each thread; `b`/`e` async
  events for settlement calls; `i` instants for retransmits. Process/thread names
  via `M` metadata events.
- `summary.json`: each metric with unit, p50/p90/p99 for durations, totals for
  counts, `"no data"` where none, settings, versions, complete/incomplete.
- Verify by opening `trace.json` at https://profiler.firefox.com.

**Done when:** the trace opens in the Firefox Profiler with named threads and step
markers; the summary has all seven metrics.

### Phase 7 — Full run, measurement cost, docs

- `cargo xtask run`: start Surfpool, deploy and initialize, start rollup, start
  collector, run `client run`, stop collector, print the results folder.
- Measurement cost check: the same scenario with probes off and on; median client
  latency must differ by less than 5% (user stories, "Measurable limits"). Record
  both numbers.
- `cargo xtask verify`: fmt, clippy with warnings denied, all tests, settlement
  task.
- README: how to run, what each metric means, limits (trusted sequencer, in-memory
  state, normal load only), "What I would do differently".
- Update `architecture/workspace.dsl` with every version chosen; re-run
  `validate` and `inspect` (see below).

**Done when:** `cargo xtask verify` and `cargo xtask run` pass in the VM; README
and `DECISIONS.md` are complete.

## Checks the architecture must keep passing

```sh
cd architecture
java -jar ~/tools/structurizr.war validate -workspace workspace.dsl
java -jar ~/tools/structurizr.war inspect -workspace workspace.dsl -severity error
```

## Risks (start with these)

1. **Marker symbols disappear under LTO or inlining.** Check with `nm` in phase 2,
   in a release build, before building probes on them.
2. **Kernel queue delay (metric 2) depends on kernel function names**, which change
   between versions. Confirm the chosen functions exist on Linux 7.3 with
   `sudo bpftool btf dump file /sys/kernel/btf/vmlinux | grep <name>`; prefer
   tracepoints and BTF-enabled fentry where available.
3. **Surfpool on Linux aarch64.** Install it in phase 0; if no build exists, stop
   and ask the author.
4. **4 CPUs shared** by rollup, Surfpool, client and collector affect metrics 4 and
   5. Run every measurement with the same setup.

## Reference material (read, do not copy)

- `../Basic_Rollup/rollup_core/src/sequencer.rs` — how Agave SVM crates are wired.
- `../Basic_Rollup/programs/settlement_program/` and
  `../Basic_Rollup/docs/settlement-decisions.md` — the settlement design followed.
- `../agave-repo/agave` — Agave source for the SVM and banking-stage metrics.
- https://aya-rs.dev/book/ — eBPF in Rust.
- Firefox Profiler Chrome importer:
  `src/profile-logic/import/chrome.ts` in `firefox-devtools/profiler`.
