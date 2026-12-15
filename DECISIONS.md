# Decisions

One section per significant decision: what I chose, the options I considered, why,
what it cost, and what would make me choose differently. The cost is stated even
when it is uncomfortable; a decision with no downside is usually not described
honestly.

Evidence is named where it exists: a test, a command, or a run under `runs/`.

## 1. Pin the Agave SVM crates to 4.4.1

- **Options:** 4.4.1 (what `Basic_Rollup` uses), or the newest 4.5 line.
- **Choice:** every `agave-*`, `solana-svm*`, `solana-runtime-transaction`,
  `solana-fee`, `solana-system-program` and `solana-program-runtime` dependency is
  pinned with `=4.4.1`, and the rollup reproduces the same 37 inactive Mainnet
  features.
- **Why:** the sample proved this combination executes the System transfer path.
  The capstone's question is about measurement, not about chasing a newer SVM; a
  version that already works removes a whole class of unknowns.
- **Cost:** one version behind. Bumping means re-checking the feature snapshot and
  the internal types (`RuntimeTransaction`, `TransactionBatchProcessor`) that are
  not a stable public API.
- **Would change if:** a 4.5 fix is needed for correctness, or the pinned types stop
  compiling against the toolchain.

## 2. Anchor 1.2.2, with the program id derived from the keypair

- **Options:** Anchor 2.0 (release candidate), Anchor 1.1.2, or 1.2.2.
- **Choice:** `anchor-lang` 1.2.2 and Anchor CLI 1.2.2. The `declare_id!` in
  `programs/settlement/src/lib.rs`, `Anchor.toml` and `scripts/rollup-env.sh` is the
  public key of `target/deploy/settlement-keypair.json`.
- **Why:** 1.2.2 is stable, the CLI matches the crate, and the deployed program must
  have exactly the id the rollup and client call. Deriving it from the keypair keeps
  the three places consistent.
- **Cost:** the keypair must be kept; regenerating it changes the id in three files
  and invalidates every deployment. Anchor 2.0 features are unavailable.
- **Would change if:** Anchor 2.0 ships stable and the IDL or account tooling is
  needed.

## 3. Run Surfpool on the Mac, not in the Lima VM

- **Options:** Surfpool inside the VM (the original architecture), on the Mac, or an
  x86_64 VM.
- **What happened:** Surfpool 1.10 publishes no Linux arm64 binary, and building it
  in the VM failed on `openssl-sys`. The Anza Solana CLI that deploys the program is
  also macOS-only here.
- **Choice:** Surfpool on the Mac (`scripts/bootstrap-chain.sh`); the rollup in the
  VM reaches it at `host.lima.internal:8899`.
- **Why:** it keeps every run identical, and it is the only combination that builds
  and deploys with the tools available.
- **Cost:** the settlement round trip (metric 6) and TCP health (metric 7) include
  the VM's virtual network. They compare between runs on the same setup, but they
  are not same-kernel numbers, and the boundary is visible in the deployment
  diagram.
- **Would change if:** an arm64 Linux Surfpool build exists, or the VM runs x86_64.

## 4. Build the Anchor program on the Mac

- **Options:** build inside the VM, or on the Mac and copy the `.so`.
- **Choice:** `cargo build-sbf --manifest-path programs/settlement/Cargo.toml` on
  the Mac; the SBF `.so` is copied into `target/deploy/` and deployed by
  `scripts/bootstrap-chain.sh`.
- **Why:** `cargo-build-sbf` exists only in the macOS/Anza toolchain here, and the
  output is SBF, so it runs wherever Surfpool runs.
- **Cost:** two environments, and the program build is not part of `xtask verify`
  (verify fails with a clear message if the `.so` is missing).
- **Would change if:** the Solana CLI ships an arm64 Linux build that installs
  cleanly in the VM.

## 5. Make the Lima home mount writable

- **Options:** build in a VM-only directory, sync the tree, or make the mount
  writable.
- **Choice:** `~/.lima/default/lima.yaml` sets `writable: true`.
- **Why:** the project builds into `target/` inside the shared home, and a
  read-only mount fails at the first compile.
- **Cost:** the VM can write to the host home; that is a wider blast radius than a
  read-only mount.
- **Would change if:** the project moves to a VM-local checkout with a deliberate
  sync step.

## 6. The client signs v1 transactions only

- **Options:** legacy transactions, v0 with an address-lookup loader, or v1.
- **Choice:** v1 messages with their own compute-unit limit and loaded-accounts
  size limit.
- **Why:** v1 is the format the SVM setup accepts without an address-lookup loader,
  and it carries the per-message budget the rollup checks.
- **Cost:** legacy and v0 clients cannot pay. The decode path accepts them, but
  `validate` refuses v0, so the failure is deliberate and visible.
- **Would change if:** the rollup needs to accept wallets built by other tooling.

## 7. One sequencer thread owns all state

- **Options:** a lock around shared state with concurrent handlers, an actor with a
  channel, or a database with transactions.
- **Choice:** the HTTP API sends every request over an `mpsc` channel to one
  sequencer thread; that thread alone reads and writes `Store`, one transaction at
  a time.
- **Why:** no account locks, no half-applied transactions, and a total order that
  makes the per-thread timeline meaningful. The probes also get a clean
  one-transaction-at-a-time sequence to match.
- **Cost:** throughput is one core, and a slow settlement call blocks the sequencer
  while it waits. That is visible in the run: a leave holds the thread for about
  511 ms.
- **Would change if:** throughput becomes the goal. The first step would be a
  separate settlement worker, not parallel execution.

## 8. Marker functions, with a guard against folding

- **Options:** uprobes on ordinary functions or source lines; a userspace timer; a
  custom perf event; empty `#[no_mangle]` marker functions.
- **What happened:** in the release build the two empty markers were merged into
  one address (identical code folding), so both uprobes fired on every call. Steps
  were counted twice and paired across transactions; decode showed a p90 of 52 ms.
- **Choice:** each marker passes its own constant to `black_box`, so the bodies
  differ; `cargo xtask run` reads `nm` and refuses to measure if the two symbols
  share an address.
- **Why:** the functions survive inlining and LTO, and the guard turns a silent
  measurement bug into a stopped run.
- **Cost:** one constant per call (negligible), and the marker names are now an
  interface the probes depend on.
- **Evidence:** `runs/2026-12-14T17-16-56Z` has 1,200 of 1,200 transactions with all
  four steps and sane percentiles (decode p50 8 µs, p99 35 µs), after the fix. The
  earlier run `runs/2026-12-14T17-13-42Z` is kept as the failure: decode p90 52 ms,
  2,399 step events for 1,200 transfers.
- **Would change if:** the probes move to a stable ABI or a userspace timing API
  that does not need symbols.

## 9. Match transactions by thread order and signature

- **Options:** match every step by the signature argument, or match by thread and
  order.
- **Choice:** decode and validate run before the signature is parsed, so their
  markers receive the wire bytes. The collector groups the steps between one decode
  and the next on the sequencer thread, and labels the group with the execute
  step's signature.
- **Why:** it gives every step a transaction identity without changing the decode
  order or parsing the signature twice.
- **Cost:** correctness depends on the single-thread, one-at-a-time sequencer. If
  execution ever became parallel, groups could interleave and the labels would be
  wrong.
- **Evidence:** the live run labels 1,200 of 1,200 transactions with all four
  steps.
- **Would change if:** the sequencer runs transactions in parallel, at which point
  the request id or an explicit transaction id must be passed to every marker.

## 10. Kernel queue delay per socket, cleared on close

- **Options:** measure from packet arrival (TC) to read; from `sock_def_readable`
  to `tcp_recvmsg`; or from accept to read.
- **Choice:** `sock_def_readable` records when data first arrives on a socket,
  `tcp_recvmsg` by a rollup thread ends the wait, and a `tcp_close` kprobe forgets
  the entry.
- **Why:** this is the queue the rollup actually experiences. The close probe was
  added after a real failure: a socket closed with unread data left a timestamp
  behind, the kernel reused the memory for a new socket, and the new socket showed
  seconds of delay.
- **Cost:** three kprobes on kernel functions whose names can change between
  versions. If one cannot attach, the collector reports "no data" rather than a
  wrong number. The measurement covers TCP sockets only.
- **Evidence:** before the close probe, kernel queue p99 was 6.4 s; after it,
  p99 is 232 µs in `runs/2026-12-14T17-16-56Z`.
- **Would change if:** the kernel exposes a stable socket-queue tracepoint, or the
  rollup moves off TCP.

## 11. The sequencer depends on a settlement trait

- **Options:** call `Settlement` directly; define the trait next to the settlement
  client; define it in a shared crate.
- **Choice:** `SettlementChain` (two methods) lives in `rollup/src/settle.rs` next
  to its consumer. The real client implements it; tests use a chain that fails on
  purpose.
- **Why:** it proves "a failed leave keeps the wallet and its balance, and can be
  retried" without breaking a real chain, and it keeps the sequencer independent of
  the RPC client's details.
- **Cost:** one `Box<dyn>` call per join and per leave; nothing on the transfer
  path.
- **Evidence:** `rollup/src/sequencer.rs`:
  `a_failed_leave_keeps_the_wallet_and_its_balance_and_can_be_retried` and
  `leaving_without_having_joined_is_refused`.
- **Would change if:** the sequencer ever needs more than two settlement
  operations, or the dynamic call shows up in a profile.

## 12. Settlement-program tests live in their own workspace

- **Options:** one workspace for everything, or a separate workspace for the
  LiteSVM tests.
- **Choice:** `programs/settlement-tests` is its own workspace, with LiteSVM 0.18
  and the v3 Solana crates; `cargo xtask verify` runs both test suites.
- **Why:** LiteSVM 0.18 uses the v3 Solana crates; the rollup pins Agave 4.4.1.
  Cargo cannot resolve two incompatible versions of the same crate in one graph.
- **Cost:** two `Cargo.lock` files, and the settlement tests are not part of
  `cargo test --workspace`; the xtask has to run them explicitly.
- **Would change if:** LiteSVM moves to the v4 crates, or the rollup no longer pins
  4.4.1.

## 13. Fix the normal-load scenario

- **Options:** a variable load, a flood, or one repeatable scenario.
- **Choice:** 10 wallets join, 1,200 transfers at 20 per second for 60 seconds,
  and all wallets leave. The numbers live in `xtask/src/main.rs`.
- **Why:** one fixed scenario makes runs comparable, and it matches the normal-load
  limit in the user stories. A flood would answer a different question and was out
  of scope.
- **Cost:** the results say nothing about behaviour under overload, and 20/s does
  not stress the SVM.
- **Evidence:** `cargo xtask cost` measures the same scenario with probes off and
  on: median 18,005 µs vs 18,148 µs, +0.8% against a 5% limit.
- **Would change if:** the question becomes "where does it break?", which needs a
  load sweep and a different run mode.

## 14. Keep the build environment in the repository

- **Options:** document the variables, or commit them in `.cargo/config.toml` and
  the scripts.
- **Choice:** `ZSTD_SYS_USE_PKG_CONFIG=1` is in `.cargo/config.toml`, and
  `TMPDIR=$HOME/tmp` is used in the documented VM commands.
- **Why:** the VM's `/tmp` is a 2 GiB tmpfs that fills while linking the Solana
  crates, and `libzstd-dev` is present but its vendored build is not wanted.
- **Cost:** the repository carries a machine-specific setting; `TMPDIR` still has
  to be remembered on the command line.
- **Would change if:** the VM's `/tmp` is resized, or the crates stop linking zstd.

## 15. Surfpool as the settlement chain

- **Options:** LiteSVM, `solana-test-validator`, or Surfpool.
- **What happened:** I had trouble getting a chain to run the settlement layer.
  LiteSVM runs a program inside the test process, but it is not a running chain the
  rollup can send transactions to over RPC. `solana-test-validator` is a full
  validator: slower to start and heavier to set up for every run.
- **Choice:** Surfpool for the running chain. LiteSVM stays, but only for the
  program's rule tests (§12).
- **Why:** Surfpool starts fast, needs no validator setup, and answers JSON-RPC like
  a real cluster, so the rollup settles the same way it would against a real one.
- **Cost:** Surfpool is not a real validator, and it has no transaction (TPU) port.
  It also had no Linux arm64 build, which forced it onto the Mac (§3).
- **Would change if:** I needed validator behaviour Surfpool does not copy, or a
  UDP/QUIC send path; then `solana-test-validator` would be worth its cost.

## 16. TCP only: no UDP and no XDP send path

- **Options:** keep the planned XDP / AF_XDP fast path, which sends raw UDP, or
  measure the HTTP-over-TCP traffic the rollup really has.
- **What happened:** there was no UDP target. Agave's transaction port accepts QUIC
  only since 4.0, and Surfpool has no transaction port at all.
- **Choice:** drop the XDP send path. All traffic is HTTP over TCP, and the probes
  only watch it: a TC classifier counts loopback ingress, kprobes time the TCP
  receive queue, and a tracepoint counts retransmits.
- **Why:** a fast path with nothing to send to would measure nothing real, and
  observing without changing traffic is the point of the project.
- **Cost:** the kernel-bypass work from week 4 is not in the capstone. Ingress
  counts all loopback traffic, not only the rollup's, and retransmits are counted
  for the whole machine.
- **Would change if:** the chain accepted UDP or QUIC transactions; then an XDP
  path could be measured against the TCP one.

## The two decisions I am most sure about

1. **One sequencer thread (§7).** It removes a class of concurrency bugs, and the
   trace shows the cost honestly: settlement blocks the thread for about 511 ms.
   The tests and the live run both depend on the total order.
2. **The close probe for kernel queue delay (§10).** The before/after number is
   unambiguous: p99 6.4 s → 232 µs, and the earlier figure was physically
   impossible for a loopback request. `runs/2026-12-14T17-13-42Z` keeps the failure,
   `runs/2026-12-14T17-16-56Z` the fix.

The README's "What I would do differently" lists the three changes I would make
first, in order, with the reason for each.
