# Portfolio entry: SVM rollup with eBPF observability

## What the project is

A new SVM rollup for SOL transfers, with eBPF probes at every hop. A wallet joins by
locking SOL on a local chain, pays other joined wallets through the rollup, and
leaves with its final balance settled back on chain. One normal-load run writes two
files: `trace.json`, a per-thread timeline for the Firefox Profiler, and
`summary.json`, with seven metrics and their p50/p90/p99.

The rollup is new code. `Basic_Rollup` was a reference for ideas only.

## What it does

- The HTTP API accepts join, pay, check and leave; every request goes to one
  sequencer thread, the only owner of balances and receipts.
- A transfer runs decode → validate → SVM execute → commit, with the real Agave SVM
  (4.4.1) under Mainnet's inactive-feature snapshot.
- An Anchor program (1.2.2) holds the settlement rules: one setup, wallets join by
  committing SOL to a treasury PDA, and only the sequencer key may pay a wallet out.
- eBPF probes observe: uprobes on marker functions for each step, kprobes on the TCP
  receive path for queue delay, scheduler tracepoints for off-CPU and CPU wait, a
  tracepoint for retransmits, and a TC classifier for loopback ingress.
- A privileged collector reads the ring buffer and writes the run's trace and
  summary. The rollup stays unprivileged.

## Decisions I made, and why

The full list, with options, costs and what would change my mind, is in
`DECISIONS.md`. The ones worth reading first:

1. **One sequencer thread owns state.** No account locks and no half-applied
   transactions; the cost is that a 511 ms settlement blocks the thread.
2. **Marker functions instead of source-line probes.** The two markers must keep
   different addresses, or both probes fire on every call; `xtask run` checks this
   before measuring.
3. **Kernel queue delay measured per socket, cleared on close.** Without the close
   probe, reused socket memory produced a 6.4 s p99; with it, 232 µs.
4. **Surfpool on the Mac.** There is no Linux arm64 build, so settlement timing
   includes the VM's virtual network; the deployment diagram shows the boundary.

## The evidence

- 31 automated tests pass with warnings denied (`cargo xtask verify`).
- A full normal-load run: 10 wallets, 1,200 transfers at 20/s, all leave; 0 events
  lost; 1,200 of 1,200 transactions carry all four steps
  (`runs/2026-12-14T17-16-56Z/`).
- The rollup's own work is about 0.11 ms of the 18.2 ms a client waits; validation
  is the largest step. Settlement is about 511 ms, dominated by the chain's slot.
- Measurement costs +0.8% on the median transfer, against a 5% limit
  (`cargo xtask cost`).
- Every user-story rule maps to a named test or live result in the README table.

## What I learned

Before measuring, I had no clear expectation of where a transfer's time would go.
The numbers answered it: the rollup's own work is about 0.11 ms of the 18.2 ms a
client waits. Signature validation is the largest step inside the rollup, and
nearly all the rest is two HTTP round trips. Settling a wallet on chain takes about
511 ms.

The measurement bugs taught me two things. First, a number that cannot be true
means the measurement is wrong, not the system: a 6.4 s queue delay on one machine
came from reused socket memory, and a probe on `tcp_close` brought it to 232 µs.
Second, a release build is not always the code I wrote: the compiler merged my two
marker functions, so every step was counted twice until I made them different and
added a check.

Next time I would run everything in one Linux VM, chain included, to cut the trip
between the VM and the Mac out of the settlement and TCP numbers.
