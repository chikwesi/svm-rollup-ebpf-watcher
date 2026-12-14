# Short presentation: architecture and technologies

Five minutes, in this order. Each part is about 45 seconds; the last minute is for
questions. The point is not to show every file; it is to show that every part has a
job, and that each choice has a cost you can name.

## 1. The problem (45 s)

Say: "A rollup gives one number from outside: the request took 18 ms. That number
cannot support a decision, because it hides four different costs: time in the kernel
queue, time in decode and validation, time in the SVM, and time settling on chain.
My capstone builds the rollup, then attaches eBPF programs at each hop so one run
says which part owns the time."

Show: the p50 table from `README.md` (client 18.2 ms, rollup work 0.11 ms,
settlement 511 ms).

## 2. The architecture (60 s)

Show: the diagram at the top of `docs/architecture.md`.

Say, following the arrows: "The wallet client speaks JSON over HTTP to the rollup's
API. The API touches no state: it sends every request over one channel to a single
sequencer thread, which is the only owner of balances and receipts. A transfer goes
decode, validate, execute on Agave's SVM, then commit. Leaving goes through the
settler to Surfpool, and the wallet is removed only after the chain confirms.

The probes are separate. Uprobes attach to marker functions around each step;
kprobes watch the TCP receive path; tracepoints watch the scheduler; a TC classifier
counts loopback ingress. They write to a ring buffer, and a privileged collector
reads it and writes the trace and the summary. The rollup itself never holds a
privilege."

## 3. The technologies, and why (60 s)

Say, one sentence each:

- **Agave SVM 4.4.1, pinned.** "The transaction processor is the real thing, not a
  simulation. I pinned 4.4.1 because the sample proved the transfer path and the
  internal types are not a stable API."
- **Anchor 1.2.2 for settlement.** "The program is small: initialize once, commit to
  join, exit to leave. Anchor gives account checks and PDAs without a framework I
  would have to debug."
- **aya 0.16 and aya-ebpf 0.3.** "Probes in Rust, loaded by the same language as the
  rest. No C and no separate build system."
- **axum and tokio.** "Six routes and one channel; axum gives typed JSON on the
  runtime tokio already provides."
- **LiteSVM 0.18 for the program tests.** "Every settlement rule runs in-process in
  milliseconds, in its own workspace because it needs the v3 Solana crates."
- **Surfpool on the Mac.** "There is no Linux arm64 build, so the chain runs on the
  host and the VM reaches it at `host.lima.internal`. That is why settlement timing
  includes a virtual network hop."

If asked "why not X?": every direct dependency has its reason and the alternative
rejected in the README's **Technologies** section.

## 4. The two decisions with the clearest costs (45 s)

Say:

1. **One sequencer thread.** "No account locks and no half-applied transactions.
   The cost is visible: a leave blocks the thread for 511 ms. If throughput were the
   goal, I would move settlement to its own worker first."
2. **A close probe for the kernel queue.** "Without `tcp_close`, a closed socket
   left a timestamp behind, the kernel reused the memory, and p99 showed 6.4
   seconds. The fix brought it to 232 µs. That is in DECISIONS.md §10, with both
   runs kept."

Mention one you changed your mind about: "I planned the chain inside the VM. The
build failure forced it onto the Mac, and I kept the cost in the open instead of
hiding it."

## 5. Evidence and what is next (30 s)

Say: "The gate is executable: `cargo xtask verify` runs 31 tests with warnings
denied. A full run writes all seven metrics with zero lost events and every one of
1,200 transactions labelled. Measurement costs 0.8%, under the 5% limit. The trace
opens in the Firefox Profiler.

What I would do next: one HTTP connection per client, a request id at the edge so
queue delay ties to a transaction, and the chain in the same VM."

## Questions to expect

- **"Is 0.8% believable?"** "It is a median over 1,200 transfers, measured by the
  same client in two runs, and `xtask cost` fails above 5%."
- **"Why is validate the largest step?"** "It is the signature check, and it is per
  transaction; decode and commit are smaller."
- **"Does the probe change behaviour?"** "No: the probes only observe, the TC
  classifier always returns `TC_ACT_OK`, and the rollup is unprivileged."
- **"What is not measured?"** "Disk (there is none), lock contention (there is one
  owner), and parallel execution (there is none)."
