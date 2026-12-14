# Portfolio entry: SVM rollup with eBPF observability

> **Draft for you to finish.** The project facts and evidence below are from the
> repository. The "What I learned" section is deliberately empty: every sentence in
> a portfolio entry has to be yours, and you will be asked about it. Replace the
> prompts with your own words before saving this on Amussis.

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

> Write this in your own words. Three short paragraphs, concrete rather than
> general:
>
> 1. What did you believe about performance before this project that the numbers
>    changed? (For example: where you expected the time to go, versus where it
>    went.)
> 2. What did the measurement itself teach you? (For example: the folded markers,
>    the socket-memory bug, what "no data" is for.)
> 3. What would you do differently in how you plan and verify a system now?
