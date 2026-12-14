# Capstone: an SVM rollup with eBPF observability

- **Status:** complete — built, tested, and measured; evidence in `README.md`.
- **Course:** Amussis, SVM Engineering cohort.
- **The rollup is new.** `../Basic_Rollup` (SOL-transfer rollup: HTTP API,
  sequencer, Agave SVM execution, account state, receipts, optional settlement) is a
  reference for ideas only; its code is not copied.
- **Earlier idea kept for reference:** `../CAPSTONE_IDEA.md` (the four-hop ledger).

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

## The three essential metrics

Proposed set, to be confirmed in the user stories:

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
target: Agave's TPU accepts transactions over QUIC only since 4.0
(`../agave-repo/agave/CHANGELOG.md`), and Surfpool has no TPU port. All traffic is
HTTP over TCP. The eBPF programs only observe; they do not change the rollup's
behaviour.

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

## Stack

| Part | Choice | Notes |
|---|---|---|
| Rollup | Rust, Agave SVM | new code; `Basic_Rollup` as reference only |
| Settlement layer | Anchor program, latest stable Anchor | currently `anchor-lang` 1.2.2; the installed CLI is 1.1.2 and needs upgrading. Anchor 2.0 is still a release candidate, so it is not used. |
| Program tests | LiteSVM | fast in-process tests of the settlement program |
| Local chain | Surfpool, **inside the Lima VM** | end-to-end settlement flow over JSON-RPC. Installed on macOS (1.2.1), not yet in the VM. |
| eBPF | Rust with [aya](https://aya-rs.dev) | observation only |
| Linux environment | Lima VM (`default`: Linux aarch64, 4 CPUs, 4 GiB RAM) | eBPF programs run here; macOS cannot load them |

### Why Surfpool runs inside the VM

- The settlement round trip (metric 6) and TCP health (metric 7) then measure the
  rollup and the chain, not the VM's virtual network to macOS.
- eBPF can see both ends of the connection, since both are on the same kernel.
- One environment to set up, and the demo runs the same way every time.

Cost: Surfpool must be installed in the VM (Linux aarch64), and the VM's 4 CPUs
are shared by the rollup, Surfpool and the load client, which affects metrics 4
and 5. Run the same setup for every measurement so runs stay comparable.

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

## Open questions

- None. Decided 14 December 2026 (see `architecture/workspace.dsl`):
  - the rollup calls empty marker functions with the transaction signature, and
    uprobes on them tie kernel events and rollup steps to one transaction;
  - the collector is its own privileged process; the rollup stays unprivileged;
  - the load runner is the wallet client's run mode, not a separate program.

## Next steps

1. User stories (`docs/user-stories.md`).
2. Architecture diagram.
3. Upgrade the Anchor CLI, then write the settlement program with LiteSVM tests.
4. Build a first eBPF probe on the rollup inside the Lima VM.
