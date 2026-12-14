# Rollup observability

A new SVM rollup for SOL transfers, settled on a local chain, with eBPF probes that
show where each transaction's time goes. One run produces a timeline for the
Firefox Profiler and a summary with seven metrics.

- What and why: [`CAPSTONE.md`](CAPSTONE.md)
- User stories: [`docs/user-stories.md`](docs/user-stories.md)
- Architecture: [`architecture/workspace.dsl`](architecture/workspace.dsl)
- Decisions and their costs: [`DECISIONS.md`](DECISIONS.md)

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
| `xtask/` | `verify`, `run`, `run --no-probes`, `cost` |
| `scripts/` | Start the chain (Mac) and the rollup (VM) by hand |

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
