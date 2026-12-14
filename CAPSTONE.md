# Capstone: an SVM rollup with eBPF observability

- **Status:** complete — built, tested, and measured; evidence in `README.md`.
- **Course:** Amussis, SVM Engineering cohort.
- **The rollup is new.** [Basic Rollup](https://github.com/bergabman/Basic_Rollup)
  (SOL-transfer rollup: HTTP API, sequencer, Agave SVM execution, account state,
  receipts, optional settlement) is a reference for ideas only; its code is not
  copied.
- **Earlier idea kept for reference:** the four-hop ledger (not part of this
  repository).

## What changed and why

This is the week-2 specification, updated to match the code that was built.

1. **Three metrics became seven.** Ingress, kernel queue delay and sequencer steps
   could not explain gaps where no code ran, or the cost of the last hop. Off-CPU
   time, CPU wait, settlement round trip and TCP health answer the questions the
   first three leave open.
2. **The XDP send path was dropped for a TC classifier.** There is no UDP target:
   the rollup is HTTP over TCP. A TC program counts ingress on loopback, which is
   all the first metric needs; an XDP drop path would have changed traffic the
   project only wants to observe.
3. **The chain runs on the Mac, not in the VM.** Surfpool 1.10 has no Linux arm64
   build. Settlement now includes the VM's virtual network; every run is compared
   against runs on the same setup (DECISIONS.md §3).
4. **Measurement attaches to marker functions, not to source lines.** The release
   build inlines and reorders, so uprobes on ordinary functions are fragile. Two
   `#[no_mangle]` functions with different bodies survive, and the collector checks
   their addresses before measuring (DECISIONS.md §8).
5. **The collector is its own privileged process.** The rollup stays unprivileged;
   only the collector loads probes and reads maps.
6. **Transactions are matched by thread order, not only by signature.** Decode and
   validate run before the signature is parsed, so their markers carry the wire
   bytes. The collector groups steps between one decode and the next on the single
   sequencer thread (DECISIONS.md §9).
7. **Verification became executable.** 31 automated tests, a full normal-load run,
   and a 5%-median measurement-cost gate; the last measured cost was +0.8%.

## One sentence

Build an SVM rollup and attach eBPF programs at chosen hook points so its performance
and vital signs can be measured while it runs, without guessing where time goes.

## The problem

From outside, a rollup gives one number: "the request took X ms". That total hides
where the time was spent — the network, the kernel, the sequencer, the SVM, state
commits or settlement. Without a breakdown, nobody can say why the rollup is slow
or what to fix first.

## The question the capstone answers

> When the rollup slows down, where exactly is the time being spent, and why?

## What gets built

1. **The rollup** — a new SVM rollup with an Anchor settlement program, written
   from scratch. `Basic_Rollup` is consulted as a reference, not duplicated.
2. **eBPF programs** at hook points along a transaction's path, collecting data
   into BPF maps with very low overhead.
3. **A userspace collector** that reads the maps and turns them into metrics.
4. **Output files per run** under normal load: a trace for the Firefox Profiler
   and a summary of the numbers (see below).

## The first three metrics

| # | Metric | Hook | Question it answers |
|---|---|---|---|
| 1 | **Network ingress: packets, bytes, drops** | eBPF network program (measurement only) | How much traffic reaches the rollup, and is any of it lost? |
| 2 | **Kernel queue delay** | tracepoints / kprobes on socket receive | How long does a request wait in the kernel before the rollup reads it? |
| 3 | **Sequencer phase latency** (decode, validate, SVM execute, commit) | uprobes on the rollup binary | Which part of the rollup itself takes the time? |

Together they split one request's time into *outside the process* (1, 2) and
*inside the process* (3).

## Additional metrics (chosen)

| # | Metric | Hook | Question it answers |
|---|---|---|---|
| 4 | **Off-CPU time** | `sched_switch` tracepoint | How long are rollup threads waiting instead of running? |
| 5 | **CPU wait time** (scheduler run-queue delay) | `sched_wakeup` + `sched_switch` tracepoints | How long does a ready thread wait for a CPU? |
| 6 | **Settlement round trip to Surfpool** | kprobes on `tcp_sendmsg` / `tcp_recvmsg`, or uprobes on the RPC client | How long does each settlement call to the chain take? |
| 7 | **TCP health** | `tcp_retransmit_skb`, `tcp_probe` tracepoints | Are retransmits or a small window slowing requests? |

Metric 6 covers the last part of a transaction's path, rollup → chain. Metrics 4
and 5 explain gaps the phase timings (3) cannot: time when no code is running.

## No XDP send path

The XDP / AF_XDP send path is **dropped**. It needs raw UDP, and there is no UDP
target: Agave's TPU accepts transactions over QUIC only since 4.0, and Surfpool has
no TPU port. All traffic is HTTP over TCP. The eBPF programs only observe; they do
not change the rollup's behaviour.

## Not chosen (possible later)

| Measurement | Hook | Question it answers |
|---|---|---|
| **Lock contention** | uprobes on lock calls, or `futex` syscalls | How long do threads wait on the state lock? |
| **Disk I/O latency** | block layer tracepoints | How long do state writes take on disk (if state is persisted)? |
| **Syscall counts and time** | `raw_syscalls` tracepoints | Where does the rollup spend time in the kernel? |

## Metrics validators measure (reference)

Important metrics Agave validators report, and what each would mean for the rollup.
Candidates for later versions:

| Validator metric | What it measures in Agave | Rollup equivalent |
|---|---|---|
| Transactions processed / committed / failed per slot | banking stage leader metrics | transactions accepted, executed, rejected per batch |
| Compute units per block, block fill | cost model, banking stage | CUs per batch, how full a batch is |
| Banking stage timing | time in load, execute, commit, record | sequencer phase latency (metric 3) |
| Signature verification time | sigverify stage | validate phase time |
| Replay time per slot | replay stage | time to rebuild state from the log |
| Slot time, skipped slots | PoH, leader schedule | batch interval, missed batches |
| Vote latency, vote credits | tower / Alpenglow votes | settlement latency on the cluster |
| Packets received, dropped, retransmitted | fetch stage, Turbine, QUIC | metric 1 |
| QUIC connections, throttled streams | TPU QUIC server | open connections, requests refused |
| Accounts DB load / store time, cache hits | accounts-db | account load and commit time |
| Snapshot creation time | snapshot service | checkpoint time (if added) |
| CPU, memory, off-CPU time, threads | system metrics | process vitals |

## Other candidate hook points (later, not in the first version)

| Area | Possible hook | What it could measure |
|---|---|---|
| Network ingress | XDP or TC in observe-only mode | packet rate, drops, bytes |
| Kernel | tracepoints / kprobes on socket receive | queueing delay before the process reads |
| Sequencer | uprobes on sequencer functions | per-phase latency: decode, validate, execute, commit |
| SVM execution | uprobes around execution | execution time per transaction or batch |
| State | uprobes on commit / lock | commit latency, lock contention |
| Settlement | userspace timing | settlement latency and cost |
| Process vitals | scheduler and memory tracepoints | CPU time, off-CPU time, memory |

Which of these are in scope is decided in the architecture and user stories. Some
measurements may fit eBPF better than others; part of the work is deciding which.

## Rules of the project

- The rollup is the system under test; eBPF is the new work.
- A rollup change is made only when a measurement justifies it.
- Every metric must help answer a real question, such as "why is p99 latency
  what it is?".
- Load scenario: **normal load only**.

## How I verify it is done

- `cargo xtask verify`: rustfmt check, clippy with warnings denied, 31 tests
  (rollup incl. the HTTP API, collector report, xtask, settlement rules in LiteSVM).
- `cargo xtask run`: one full normal-load run (10 wallets, 1,200 transfers at 20/s,
  all leave). It must write `runs/<time>/trace.json` and `summary.json` with all
  seven metrics, 0 lost events, and every transaction carrying all four steps.
- `cargo xtask cost`: a run without probes and a run with them; the median
  transfer may slow by at most 5%. Last result: +0.8%.
- Every user-story rule maps to a named test or a live result, in the README table.
- The trace opens in the Firefox Profiler and the architecture matches the source.

## Out of scope

- No consensus, proofs or fraud proofs: the sequencer is trusted.
- No persisted state: a restart loses rollup balances (locked SOL stays on chain).
- No XDP/AF_XDP send path, no UDP load, no flood scenario.
- No multi-sequencer or parallel transaction execution.
- No authentication on the HTTP API; it binds to loopback.
- Not a production deployment: no TLS, monitoring stack or high availability.

## Stack

| Part | Choice | Notes |
|---|---|---|
| Rollup | Rust 1.100, Agave SVM crates 4.4.1 | new code; `Basic_Rollup` as reference only |
| Settlement layer | Anchor program, `anchor-lang` 1.2.2 | built with `cargo build-sbf` (Solana CLI 4.4.2) |
| Program tests | LiteSVM 0.18.4 | fast in-process tests in their own workspace |
| Local chain | Surfpool 1.10.0, **on the macOS host** | no Linux arm64 build; the VM reaches it at `host.lima.internal:8899` |
| eBPF | Rust with aya 0.16 / aya-ebpf 0.3, `bpf-linker` 0.13 | observation only |
| Linux environment | Lima VM (`default`: Linux 7.3 aarch64, 4 CPUs, 4 GiB RAM) | eBPF programs run here; macOS cannot load them |
| Output | Chrome Trace Event Format | opens directly in the Firefox Profiler |

### Why the chain runs on the Mac

The earlier plan had Surfpool in the VM. Surfpool 1.10 publishes no Linux arm64
binary, and building it there failed on `openssl-sys`; the Solana CLI that deploys
the program is also macOS-only here. The rollup, client, probes and collector still
run in the VM.

Cost: the settlement round trip (metric 6) and TCP health (metric 7) include the
VM's virtual network to the Mac. They are comparable between runs on the same
setup, but are not "same kernel" numbers.

## Output: one file per run, viewed in the Firefox Profiler

Each run writes files to a `runs/<timestamp>/` folder:

| File | Contents | Used for |
|---|---|---|
| `trace.json` | Chrome Trace Event Format (`{"traceEvents": [...]}`) | open in [profiler.firefox.com](https://profiler.firefox.com) |
| `summary.json` | totals and percentiles (p50, p90, p99) for every metric | the report, the README, and comparing runs |

The Firefox Profiler imports the Chrome trace format directly (its importer is
`src/profile-logic/import/chrome.ts`), so no plugin or server is needed. It supports
duration events (`X`, `B`/`E`), async spans (`b`/`e`) and instant events (`i`).

How each metric appears in the profiler:

| Metric | Shown as |
|---|---|
| 3. Sequencer phases | duration markers on each rollup thread: decode, validate, execute, commit |
| 4. Off-CPU time | duration markers "off-CPU" on the thread that was waiting |
| 5. CPU wait time | duration markers "waiting for CPU" |
| 6. Settlement round trip | async span per settlement call |
| 2. Kernel queue delay | duration marker before the request's decode marker |
| 1. Network ingress, 7. TCP health | instant markers (e.g. retransmit) and totals in `summary.json` |

The result is a timeline per thread showing where each transaction's time went.
Counters such as packet totals fit `summary.json` better than the timeline.

Optional extra: `perf record` in the VM, converted with `perf script`, also opens
in the Firefox Profiler and adds CPU samples with call stacks.

## Where it ended

All earlier open questions were decided on 14 December 2026 (see
`architecture/workspace.dsl` and `DECISIONS.md`): marker functions carry the
signature, the collector is a separate privileged process, and the load runner is
the wallet client's `run` mode.

The built system and its measured results are in `README.md`; the decisions and
their costs are in `DECISIONS.md`; the demo is in `DEMO.md`.
