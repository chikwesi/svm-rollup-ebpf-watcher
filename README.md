# Rollup observability

A new SVM rollup for SOL transfers, settled on a local chain, with eBPF probes that
show where each transaction's time goes. One run produces a timeline for the
Firefox Profiler and a summary with seven metrics.

> Paths beginning with `../` in `IMPLEMENTATION_PLAN.md` refer to the author's local
> workspace, not to this repository. Everything the project needs is in this
> repository; the sample it refers to is
> [Basic Rollup](https://github.com/bergabman/Basic_Rollup).

- What and why: [`CAPSTONE.md`](CAPSTONE.md)
- User stories: [`docs/user-stories.md`](docs/user-stories.md)
- Architecture and step-by-step flow: [`docs/architecture.md`](docs/architecture.md)
- C4 model: [`architecture/workspace.dsl`](architecture/workspace.dsl)
- Decisions and their costs: [`DECISIONS.md`](DECISIONS.md)
- Demo script: [`DEMO.md`](DEMO.md)

## What one run found

Normal load (10 wallets, 1,200 transfers at 20 per second, all wallets leave), on
the Lima VM, run `runs/2026-12-14T17-16-56Z`:

| Where | p50 | p99 |
|---|---|---|
| Client sees one transfer (blockhash + submit, two HTTP requests) | 18.2 ms | 25.3 ms |
| Kernel queue: request waits before the rollup reads it | 70 µs | 232 µs |
| Sequencer: decode | 8 µs | 35 µs |
| Sequencer: validate (signature check) | 69 µs | 115 µs |
| Sequencer: execute (SVM) | 29 µs | 79 µs |
| Sequencer: commit | 7 µs | 30 µs |
| A ready rollup thread waits for a CPU | 11 µs | 42 µs |
| Settlement round trip to Surfpool, per leaving wallet | 511 ms | 515 ms |

The rollup's own work is about 0.11 ms of the 18 ms a client waits. The rest is
outside the sequencer: two HTTP round trips with a new connection each, and the
client building and signing the transaction. Validation (signature verification) is
the largest step inside the rollup. Settlement is dominated by the chain's slot time
(400 ms on Surfpool). 0 events lost, 0 retransmits.

Measurement cost: median transfer 18,005 µs without probes, 18,148 µs with: **+0.8%**
(limit 5%), `cargo xtask cost`.

## Layout

| Folder | What |
|---|---|
| `programs/settlement/` | Anchor program: `initialize`, `commit` (join), `exit` (leave) |
| `programs/settlement-tests/` | LiteSVM tests of every settlement rule (own workspace) |
| `rollup/` | HTTP API, sequencer (one owning thread), in-memory store, settler, marker functions |
| `client/` | `initialize`, `join`, `pay`, `check`, `leave`, `run` (the normal-load scenario) |
| `probes/` | eBPF programs (aya-ebpf): uprobes, kprobes, tracepoints, TC classifier |
| `collector/` | Loads the probes, reads events, writes `trace.json` and `summary.json` |
| `xtask/` | `verify`, `run`, `run --no-probes`, `demo`, `cost` |
| `scripts/` | Start the chain (Mac) and the rollup (VM) by hand |

## Technologies

Every direct dependency, its resolved version, why it is here, and the alternative
I rejected. Versions are from `Cargo.lock`; the Agave crates are pinned with `=`
because their internal types and feature set must match.

### Runtime and environment

| Dependency | Version | Why | Alternative rejected |
|---|---|---|---|
| Rust (stable) | 1.100.1 (VM), 1.100.0 (Mac) | The language for every part; Agave 4.4.1 requires a recent toolchain. | Pinning an older toolchain: loses the crates' MSRV fixes. |
| Rust nightly + `bpf-linker` | nightly, 0.13.0 | eBPF needs the `bpfel-unknown-none` target and BTF, which stable Rust cannot build. | Writing the probes in C with libbpf: a second language and toolchain. |
| Cargo, rustfmt, clippy | bundled | Builds, formatting and lints; `xtask verify` runs all three. | No lint gate: warnings and style drift would go unnoticed. |
| Solana CLI + `cargo-build-sbf` | 4.4.2 | Builds the Anchor program to SBF and deploys it to the local chain. | `anchor build`: same compiler underneath, one more wrapper. |
| Anchor CLI | 1.2.2 | Matches `anchor-lang` 1.2.2 and the program's discriminator and IDL rules. | Anchor 2.0 (release candidate), Anchor 1.1.2 (older IDL). |
| Surfpool | 1.10.0 | A local chain with a fast slot and simple deployment; runs the settlement program end to end. | `solana-test-validator`: slower to start, needs the full validator; LiteSVM: no running RPC chain. |
| Lima | 1.x, kernel 7.3 aarch64 | A real Linux kernel on the Mac; eBPF cannot load on macOS. | Docker Desktop: a more indirect VM boundary; a cloud VM: costs money and changes the network. |
| Firefox Profiler | web | Opens the Chrome Trace Event Format directly and draws one track per thread. | Perfetto: also works, but its UI is heavier for this trace; speedscope: fewer thread views. |
| Structurizr DSL | 2025.x | The C4 model behind `architecture/workspace.dsl`; validates and inspects cleanly. | A hand-drawn diagram: drifts from the code; Mermaid only: less structure for components and flows. |

### Rollup

| Dependency | Version | Why | Alternative rejected |
|---|---|---|---|
| `solana-svm` | 4.4.1 | `TransactionBatchProcessor` executes a batch of real Solana transactions without the validator. This is the core of the rollup. | `solana-program-test`: a test harness with its own bank, not a serving path. |
| `solana-program-runtime` | 4.4.1 | Program cache, SBF builtins and the execution budget types the SVM needs. | Reimplementing the runtime: months of work for no benefit. |
| `solana-runtime-transaction` | 4.4.1 | `RuntimeTransaction` and `TransactionMeta` are the input types of the batch processor. | A hand-written wrapper: must track Agave's internal changes. |
| `solana-svm-transaction` | 6.0.0 | `SVMStaticMessage`, the message view the SVM reads account keys from. | Version-specific message code: breaks on the next Agave release. |
| `solana-svm-callback` | 4.4.1 | `TransactionProcessingCallback` is how the SVM asks the rollup for account data. | Loading accounts eagerly for every transaction: wrong results for writes and duplicates. |
| `agave-feature-set` | 4.4.1 | Reproduces the set of features Mainnet had inactive at 4.4.1, so execution matches. | `FeatureSet::all_enabled()`: would enable behaviour Mainnet did not have. |
| `agave-reserved-account-keys` | 4.4.1 | The reserved-key set used while loading accounts and charging fees. | A hand-written list: incomplete and easy to drift. |
| `solana-system-program` | 4.4.1 | Executes the System `transfer`; the only program the rollup runs. | Reimplementing the transfer: would no longer be the SVM's rules. |
| `solana-system-interface` | 3.3.0 | `SystemInstruction`, with the `bincode` feature, to read the transfer out of the instruction data before execution. | Parsing the instruction bytes by hand: silent breakage on a layout change. |
| `solana-fee` | 4.4.1 | Fee features and the rules for what a transaction pays. | Reimplementing fee calculation: differs by feature set. |
| `solana-fee-structure` | 4.1.0 | `FeeStructure` for the fee calculation. | Hard-coded fees: wrong after a fee change. |
| `solana-account` | 5.4.0 | `AccountSharedData` is the account representation the SVM reads and writes. | `solana-sdk`: pulls the monolithic crate and older versions. |
| `solana-transaction` | 5.1.0 | `VersionedTransaction` and `SanitizedTransaction` for decoding and validation. | Parsing the wire format by hand: unsafe and incomplete. |
| `solana-message` | 5.1.0 | v1 messages with their own compute limit, and the sanitized message view. | Legacy-only messages: no per-message compute limit. |
| `solana-instruction` | 4.0.0 | `Instruction` and `AccountMeta` for the settlement calls. | Raw instruction bytes: no type checking. |
| `solana-pubkey` | 4.4.0 | `Pubkey` parsing, formatting and comparison everywhere. | `[u8; 32]`: loses base58 parsing and display. |
| `solana-signature` | 3.6.0 | `Signature` keys receipts and timeline events. | `[u8; 64]`: no parsing or display. |
| `solana-hash` | 4.7.0 | Blockhash type for the recent-blockhash queue. | `[u8; 32]`: no parsing or display. |
| `solana-keypair` | 4.0.1 | Reads the sequencer and fee-payer keypairs and signs. | `ed25519-dalek` directly: more code, same result. |
| `solana-signer` | 4.0.0 | The `Signer` trait used by the fee payer and sequencer. | Keypair-only methods: ties callers to one type. |
| `solana-clock` | 4.0.0 | `Slot` and `MAX_PROCESSING_AGE` for the blockhash queue. | Constants in the rollup: drift from Agave. |
| `solana-rent` | 4.5.0 | Rent and the rent reserve used in fee and join checks. | Hard-coded lamports: wrong if rent changes. |
| `solana-sdk-ids` | 3.1.0 | The System program id and other well-known ids. | String constants: parsing on every use. |
| `solana-bincode` | 4.0.0 | `limited_deserialize` for instruction data, with a size limit. | `bincode`: no size-limited helper. |
| `solana-packet` | 4.5.0 | `PACKET_DATA_SIZE`, the wire-size limit a validator enforces. | A literal: silently wrong if Agave changes it. |
| `solana-commitment-config` | 3.1.1 | Commitment level for the settlement RPC calls. | A string literal at each call. |
| `solana-rpc-client` | 4.4.1 | Blocking JSON-RPC to Surfpool for commitment reads and `exit`. | `reqwest` and hand-written JSON-RPC: more code, no typed errors. |
| `settlement` (path) | 0.1.0 | Shares instruction data and account layouts with the program; one source of truth. | Duplicating the layouts in the rollup and client. |
| `wincode` | 0.6.3 | The transaction wire format Agave 4.x uses for decode and encode. | `bincode`: different wire format; `serde_json`: not what a validator receives. |
| `axum` | 0.8.9 | HTTP routing and JSON on top of tokio; small and typed. | `actix-web`: a second runtime; `hyper` directly: more boilerplate. |
| `tokio` | 1.54.2 | Async runtime, `mpsc`/`oneshot` for the sequencer thread, signals and `AsyncFd`. | `async-std`: less ecosystem support; plain threads: more manual plumbing. |
| `serde` + `serde_json` | 1.0.230 / 1.0.157 | Request and response bodies, receipts, and both result files. | `simd-json`: speed the rollup does not need; manual JSON: error-prone. |
| `thiserror` | 2.0.21 | Typed errors such as `SubmitError`, mapped to HTTP status codes. | `anyhow` only: callers could not match the failure kind. |
| `anyhow` | 1.0.105 | Context-rich errors at the binary and server boundary. | `eyre`: similar, but adds a dependency tree for no gain. |
| `base64` | 0.22.1 | Carries wire transactions in JSON. | Hex: twice the size; `serde_bytes`: binary JSON is not portable. |
| `log` + `env_logger` | 0.4.35 / 0.11.13 | Rollup logging controlled by `RUST_LOG`. | `tracing`: spans and subscribers are more than this needs. |
| `http-body-util`, `tower` (dev) | 0.1.5 / 0.5.3 | Drive the axum router in tests without opening a socket. | A real server and `reqwest`: slower and port-dependent. |

### Client

| Dependency | Version | Why | Alternative rejected |
|---|---|---|---|
| `reqwest` (blocking) | 0.12.28 | Calls the rollup's JSON API from a synchronous CLI. | `ureq`: smaller, but `solana-rpc-client` already brings `reqwest`, so this avoids a second HTTP stack. |
| `anchor-lang` | 1.2.2 | Builds `commit` and `exit` instruction data with the program's discriminator. | Hand-encoded discriminators: one typo deploys a broken call. |
| `solana-*` crates | as above | Builds, signs and submits the chain transactions for join and leave. | A separate Solana SDK: version skew with the program. |

The client also uses the workspace's `base64`, `serde_json`, `anyhow`, `wincode`
and `solana-rpc-client`, with the same reasons as in the rollup.

### Settlement program and its tests

| Dependency | Version | Why | Alternative rejected |
|---|---|---|---|
| `anchor-lang` | 1.2.2 | Program macros, account validation, PDAs, errors and the instruction discriminator. | A native Solana program: more boilerplate; Pinocchio: faster but less tooling and community support. |
| `litesvm` | 0.18.4 | Runs the built program in-process for every settlement rule; fast enough for `xtask verify`. | `solana-program-test`: a bank and a runtime, much slower; Surfpool: a network round trip per test. |
| `solana-transaction-error` | 3.4.0 | The error type LiteSVM returns, so each rejected rule is asserted against the program's own error. | Matching log strings: breaks on any message change. |
| `solana-account`, `-instruction`, `-keypair`, `-message`, `-signer`, `-transaction`, `-transaction-error` | 3.4.0 / 3.5.1 / 3.1.2 / 4.6.0 / 3.0.1 / 4.3.0 / 3.4.0 | The v3 crate set LiteSVM 0.18's API is built on; they build and sign the test transactions. | The v4 set: cannot resolve in the same workspace as LiteSVM 0.18, which is why these tests have their own workspace. |

### Probes and collector

| Dependency | Version | Why | Alternative rejected |
|---|---|---|---|
| `aya-ebpf` | 0.3.0 | eBPF programs in Rust: uprobes, kprobes, tracepoints, TC and maps, with no C. | C with libbpf: a second language and build system; `bpftrace`: cannot be embedded or versioned as a program. |
| `aya` | 0.16.0 | Loads the object, reads BTF, attaches every program, reads maps and the ring buffer. | `libbpf-rs`: a C dependency and a separate loader; `rbpf`: a VM, not a real attach path. |
| `tokio` | 1.54.2 | `AsyncFd` on the ring buffer and Unix signal handling for a clean stop. | Busy polling: burns a CPU; `libc::signal`: unsafe and easy to get wrong. |
| `serde_json` | 1.0.157 | Writes `summary.json` and the trace's JSON. | A hand-written serializer: quoting and number bugs. |

### Protocols and kernel mechanisms

| Mechanism | Why | Alternative rejected |
|---|---|---|
| JSON over HTTP | The wallet client's requests and replies; easy to inspect with `curl`. | gRPC: a schema and codegen for six routes. |
| JSON-RPC | What Surfpool and the Solana RPC client speak. | A custom chain API: no ecosystem tooling. |
| Chrome Trace Event Format | Opens directly in the Firefox Profiler, one track per thread, with durations and async spans. | pprof: sampling-oriented, not per-transaction spans; a custom HTML viewer: more work, less useful. |
| BPF ring buffer | Delivers every timed event without blocking the probe; losses are counted, not hidden. | Perf events: per-CPU ordering is harder to rebuild; a hash map: no backpressure. |
| TC classifier | Counts loopback ingress and always passes the packet. | XDP: needs a driver hook and, for the send path, UDP that this system does not use; a socket filter: sees less. |
| Tracepoints | Stable `sched` and TCP fields, with offsets read from tracefs at attach time. | Raw kprobes on scheduler internals: more fragile across kernels. |
| Kprobes | `sock_def_readable` → `tcp_recvmsg` for queue delay, `tcp_close` to clear it. | A socket tracepoint: does not expose the same arrival/read pairing. |
| Uprobes | The marker functions are the only stable way to time the rollup's own steps. | Instrumenting source lines: breaks under inlining and LTO. |
| BTF | Lets the collector load the object against the running kernel's types. | Hard-coded struct layouts: kernel-version specific. |

## Run it

The chain runs on the Mac and everything else in the Lima VM; see `DECISIONS.md` §3
for why.

**On the Mac**, once per chain:

```sh
cargo build-sbf --manifest-path programs/settlement/Cargo.toml
scripts/bootstrap-chain.sh        # Surfpool, deploy, fund keys, initialize settlement
```

**In the VM** (`limactl shell default`, then `cd` to this folder):

```sh
(cd probes && cargo +nightly build --release)   # the eBPF object, once
cargo xtask verify                              # fmt, clippy -D warnings, all tests
cargo xtask run                                 # one measured run -> runs/<time>/
cargo xtask demo                                # the same path, short enough to show live
cargo xtask cost                                # measurement cost check
```

Open `runs/<time>/trace.json` at <https://profiler.firefox.com>. Each rollup thread
is a track; the sequencer thread shows decode → validate → execute → commit per
transaction (the signature is in each marker's details), off-CPU and CPU-wait
spans, and a settle span per leaving wallet.

## View the results

Each run writes `runs/<date>T<time>Z/`. The VM shares the home folder, so the files
open directly on the Mac.

| File | What it is | How to view it |
|---|---|---|
| `trace.json` | Timeline of every rollup thread | Firefox Profiler (below) |
| `summary.json` | The seven metrics, p50/p90/p99, complete or incomplete | Text editor or `jq` |
| `client.json` | Latency the load client measured per transfer | Text editor |
| `settings.json` | Scenario settings and versions | Text editor |
| `rollup.log` | The rollup's log | Text editor or `tail` |
| `collector.log` | Probes attached, events read, events lost | Text editor |

**Timeline.** Open <https://profiler.firefox.com>, click **Load a profile from
file**, and choose `trace.json` (or drag it onto the page). Each rollup thread is a
track; the **Marker Chart** tab lists spans by name, and clicking one shows its
duration and the transaction signature (`id`). The file stays in the browser unless
you click **Upload**.

**From the terminal** (on the Mac, `brew install jq` if needed):

```sh
ls runs/                                         # runs, oldest first
LATEST=runs/$(ls runs | grep '^20' | tail -1)
jq . $LATEST/summary.json                        # all metrics
jq '.metrics."3_sequencer_steps"' $LATEST/summary.json
tail -20 $LATEST/collector.log
open $LATEST                                     # the folder in Finder
```

**Architecture diagrams.** Needs Java and `structurizr.war` (here in `~/tools/`):

```sh
cd architecture
java -jar ~/tools/structurizr.war local .
```

Then open <http://localhost:8080> and choose **Diagrams**.

VM build notes: `TMPDIR=$HOME/tmp` (the VM's `/tmp` is a 2 GiB tmpfs);
`ZSTD_SYS_USE_PKG_CONFIG=1` is set in `.cargo/config.toml`; the collector needs
`sudo`.

## The user stories, and where each is proven

| Story | Rule | Evidence |
|---|---|---|
| Set up settlement | Setting up twice fails; first setup stays | `settlement-tests`: `setting_up_twice_fails_and_the_first_setup_stays` |
| Join | Everything above the rent reserve is locked | `joining_locks_everything_above_the_rent_reserve` |
| Join | Joining twice fails, nothing changes (chain) | `joining_twice_fails_and_nothing_changes` |
| Join | Joining twice fails, balance kept (rollup) | `rollup`: `joining_twice_is_refused_and_keeps_the_balance`; live: HTTP 422 |
| Pay | Amount moves, fee 5,000 charged | `a_transfer_moves_the_amount_and_charges_the_fee`; live run balances exact |
| Pay | Sent twice: refused, no fee | `the_same_transfer_sent_twice_is_refused_without_a_fee` |
| Pay | Only joined wallets pay or are paid | `a_wallet_that_has_not_joined_cannot_pay`, `..._cannot_be_paid` |
| Pay | A failed transfer pays its fee, changes nothing else | `a_failed_transfer_pays_its_fee_and_changes_nothing_else` |
| Pay | Malformed: refused, no fee | `malformed_bytes_are_refused_without_a_fee` |
| Pay | Payer cannot cover the fee: refused | `a_payer_that_cannot_cover_the_fee_is_refused` |
| Check | A payment is found by its signature | `rollup` `api::tests`: `a_payment_can_be_looked_up_by_its_signature` |
| Check | A failed payment is found and says failed, with its fee | `a_failed_payment_can_be_looked_up_and_says_failed` |
| Check | An unknown signature: "not found"; a malformed one: bad request | `an_unknown_signature_is_not_found`, `a_malformed_signature_is_a_bad_request` |
| Check | A balance shows the result of a payment | `a_balance_shows_the_result_of_a_payment` |
| Check | A wallet not in the rollup: "not found" | `a_wallet_that_is_not_in_the_rollup_is_not_found` |
| Leave | Final balance paid on top of the reserve; wallet back to System | `leaving_pays_the_final_balance_on_top_of_the_reserve_and_returns_the_wallet`; live: 2.005 / 1.994975 SOL |
| Leave | Chain refuses or does not answer: wallet stays, can retry | `a_failed_leave_keeps_the_wallet_and_its_balance_and_can_be_retried` |
| Leave | Not joined: refused | `leaving_without_having_joined_is_refused`; live: HTTP 422 |
| Local chain | Only the sequencer key pays out | `only_the_sequencer_key_can_pay_out` |
| Local chain | Treasury must be able to pay | `an_exit_larger_than_the_treasury_is_refused` |
| Always | Never paid out twice | `a_wallet_is_never_paid_out_twice` |
| Always | Rollup fees stay in the treasury | `rollup_fees_stay_in_the_treasury` |
| Run | Whole path: join, pay, leave; own folder; settings and versions | `cargo xtask run` → `runs/<time>/settings.json` |
| Run | Lost measurements mark the run incomplete | `collector`: `lost_events_mark_the_run_incomplete`; probes count ring-buffer losses |
| See where time went | All seven metrics; units; p50/p90/p99; "no data", never 0 | `summary.json`; `a_metric_without_data_says_so_instead_of_zero`, `durations_are_microseconds_in_the_trace` |
| See where time went | Steps of one transaction carry its signature | `steps_of_one_transaction_share_the_execute_signature`; live: 1,200 of 1,200 |
| Limits | Measurement costs < 5% | `cargo xtask cost`: +0.8% |

## Limits

- **Trusted operator.** The chain checks the sequencer key and solvency, not that a
  final balance is true.
- **State is in memory.** A rollup restart loses balances; the locked SOL stays on
  the chain, and a wallet can join again because its commitment is still active.
- **The chain runs on the Mac**, so the settlement round trip includes the VM's
  virtual network (`DECISIONS.md` §3).
- **Ingress counts all loopback traffic**, not only the rollup's; **retransmits are
  counted machine-wide** (they happen in softirq context, with no rollup thread).
- **Kernel queue delay** is measured from the first `sock_def_readable` on a socket
  to the next `tcp_recvmsg` by a rollup thread. It covers TCP sockets only.
- **Normal load only.** No flood scenario.

## What I would do differently

1. Run the chain in the same VM (an x86_64 VM, or Surfpool built for arm64), so
   settlement timing has no cross-VM hop.
2. Reuse one HTTP connection per client and submit without a separate blockhash
   request; the run shows that is where 99% of a transfer's time goes.
3. Give each transaction a request id at the HTTP edge, so the kernel queue delay
   can be tied to a single transaction instead of a socket.

## License

MIT; see [`LICENSE`](LICENSE). The workspace declares it in `Cargo.toml`.
