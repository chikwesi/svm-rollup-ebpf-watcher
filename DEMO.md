# Demo

**Opening sentence.** "This is a rollup that can tell you which hop owns a
transaction's time — the kernel queue, decode, validation, the SVM, the commit, or
settlement — and it costs 0.8% to know."

**Target time:** 2 minutes 45 seconds. (Fill in the measured time after recording.)

## Before the demo

The chain runs on the Mac; everything else runs in the Lima VM.

**On the Mac, once per chain:**

```sh
cd ~/Projects/web3/amussis/rollup-observability-capstone
cargo build-sbf --manifest-path programs/settlement/Cargo.toml   # only if the .so changed
scripts/bootstrap-chain.sh
```

`bootstrap-chain.sh` starts Surfpool, deploys the settlement program, funds the
payer and fee-payer keys, and runs `client initialize` once. Do not run the second
half twice on the same chain: `initialize` refuses a second setup, by design.

**In the VM, before the demo:**

```sh
limactl shell default
cd ~/Projects/web3/amussis/rollup-observability-capstone
(cd probes && cargo +nightly build --release)   # only if the probes changed
cargo xtask verify
```

`verify` is the gate: formatting, clippy with warnings denied, 31 tests. The
collector needs `sudo`; `xtask` calls `sudo -n`, so passwordless sudo for that one
binary must already be configured.

## The demo, in order

### 1. Prove the tests pass (say this, do not wait)

Say: "Thirty-one tests: the SVM path, the HTTP API, the collector's report, and one
test per settlement rule in LiteSVM. `verify` just ran them."

If you want to show it live, the last line is:

```sh
cargo xtask verify
# verify: all checks passed
```

### 2. Run a short measured scenario

```sh
cargo xtask demo
```

This is the same path as the full run, with 3 wallets, 30 transfers at 5 per second,
6 seconds, and all wallets leave. It builds the release binaries, checks that the
two marker symbols still have different addresses, starts the rollup, starts the
collector under `sudo`, runs the client, stops the collector so it writes its files,
and prints:

```
run: results in runs/2026-12-15T...
```

Say while it runs: "Three wallets join by locking SOL on chain first. The collector
attaches uprobes to the marker functions, kprobes to the TCP receive path, tracepoints
to the scheduler, and a TC classifier to loopback. The rollup itself is unprivileged;
only the collector can load probes."

### 3. Show the summary

In the VM:

```sh
LATEST=runs/$(ls runs | grep '^20' | tail -1)
jq . "$LATEST/summary.json"
```

Say: "Seven metrics. Ingress: packets and bytes. Kernel queue delay: 70 µs median.
Decode 8 µs, validate 69 µs, execute 29 µs, commit 7 µs. Off-CPU and CPU wait fill
the gaps where no code runs. Settlement 511 ms, dominated by the chain's slot.
Zero events lost, zero retransmits."

Point at `"complete": true`: "A run is marked incomplete if the ring buffer lost an
event; it never silently reports a partial run."

### 4. Open the timeline

On the Mac:

```sh
open ~/Projects/web3/amussis/rollup-observability-capstone/runs/   # if you need the folder
```

Open <https://profiler.firefox.com>, choose **Load a profile from file**, and pick
`runs/<time>/trace.json`. Then:

1. **Marker Chart**, filter `sequencer`: decode → validate → execute → commit per
   transaction.
2. Click one marker: its duration and the transaction signature (`id`).
3. Find a `settle` span: one per leaving wallet, the round trip to Surfpool.
4. Point at the gap between two HTTP requests: that is client-side, not the rollup.

Say: "The client waits 18 ms per transfer; the rollup's own work is 0.11 ms. The
largest step inside the rollup is signature validation. Nearly all the rest is two
HTTP round trips, each on a new connection — which is the first thing I would fix."

### 5. Close

Say: "Before this, the only number was the total. Now every run says which hop owns
it, every step is tied to a transaction signature, and the measurement costs 0.8% —
under the 5% limit."

## The commands, with nothing left out

```sh
# On the Mac, once per chain
cd ~/Projects/web3/amussis/rollup-observability-capstone
cargo build-sbf --manifest-path programs/settlement/Cargo.toml
scripts/bootstrap-chain.sh

# In the VM
limactl shell default
cd ~/Projects/web3/amussis/rollup-observability-capstone
(cd probes && cargo +nightly build --release)
cargo xtask verify
cargo xtask demo

# Read the result
LATEST=runs/$(ls runs | grep '^20' | tail -1)
jq . "$LATEST/summary.json"
```

Then open `runs/<time>/trace.json` at <https://profiler.firefox.com>.

## If the live run fails

Say: "The live chain is not answering, so I will show the run I recorded." Open the
recording; the files from the last full run are in
`runs/2026-12-14T17-16-56Z/` and open the same way. In one line: stop apologising,
switch to the recording, and keep the same order of steps.

If only the collector fails, `cargo xtask run --no-probes` still runs the scenario
and writes `client.json`, but no trace; say what is missing rather than inventing it.

## Recording

The final hand-in needs a recording of this demo working. Record the terminal and
the profiler at the same time, save it in this repository (for example
`demo/demo.mp4` or `demo/demo.cast`), and write the measured time here:

- Recording: `demo/` — to be added and timed before the final hand-in.
- Measured time: — (fill in).
