# Architecture

The parts, what each owns, and what happens to a message step by step. This file
mirrors the code and `architecture/workspace.dsl` (the Structurizr C4 model). When
one changes, change the other.

The system has one job: execute SOL transfers between wallets that joined the
rollup, settle each wallet on a local chain when it leaves, and measure every hop
without changing the result.

```mermaid
flowchart LR
    holder([Wallet holder])
    operator([Operator])

    subgraph vm["Lima VM · Linux 7.3 aarch64"]
        client["Wallet client<br/>join · pay · check · leave · run"]
        subgraph rollup["Rollup (unprivileged)"]
            api["HTTP API<br/>axum"]
            seq["Sequencer<br/>one thread, one owner"]
            store[("State<br/>balances + receipts")]
            settler["Settler<br/>Solana RPC"]
        end
        probes["eBPF probes<br/>uprobes · kprobes · tracepoints · TC"]
        events[("Ring buffer<br/>EVENTS")]
        counters[("Counter maps<br/>LOST · TCP retransmits")]
        collector["Collector<br/>privileged"]
        results[("runs/time/<br/>trace.json · summary.json")]
        kernel["Linux kernel<br/>TCP · scheduler · loopback"]
    end

    subgraph mac["macOS host"]
        surfpool["Surfpool 1.10<br/>local chain"]
        program["Settlement program<br/>Anchor 1.2.2"]
        profiler["Firefox Profiler"]
    end

    holder --> client
    operator --> client
    operator --> collector
    operator --> profiler
    client -- "JSON over HTTP" --> api
    client -- "commit tx · JSON-RPC" --> surfpool
    api --> seq
    seq --> store
    seq --> settler
    settler -- "exit tx · JSON-RPC" --> surfpool
    surfpool --> program
    probes -. "uprobes on markers" .-> seq
    probes -. "uprobes on markers" .-> settler
    probes -. "TC · kprobes · tracepoints" .-> kernel
    rollup -- "TCP sockets" --> kernel
    probes --> events
    probes --> counters
    events --> collector
    counters --> collector
    collector -- "loads and attaches" --> probes
    collector --> results
    profiler -- "reads" --> results
```

## What each part owns

| Part | Owns | Source |
|---|---|---|
| Wallet client | The spoken commands and the normal-load scenario. Builds and signs transactions, calls the rollup and the chain. Owns no rollup state. | `client/src/main.rs` |
| HTTP API | The routes `/`, `/blockhash`, `/account/{address}`, `/receipt/{signature}`, `/submit`, `/join`, `/exit`; turns each request into one message for the sequencer. It never touches state. | `rollup/src/api.rs` |
| Sequencer | The only owner of state. Takes messages in arrival order on one thread, runs one transfer at a time, and calls the markers around decode, validate, execute, commit and settle. | `rollup/src/sequencer.rs` |
| State | Rollup balances of joined wallets and the receipt of every executed or failed transfer. In memory; lost on restart. | `rollup/src/store.rs` |
| Settler | Talks to the chain: reads a wallet's commitment and sends `exit` with its final balance, signed by the sequencer key. Only removes the wallet after the chain confirms. | `rollup/src/settle.rs` |
| Settlement program | The on-chain rules: one `initialize`, `commit` (join), `exit` (leave); Config, Treasury and Commitment PDAs. | `programs/settlement/src/` |
| eBPF probes | Observation only. One ring buffer for timed events, counter maps for totals, thread-id and timestamp maps for pairing. Never changes traffic or results. | `probes/src/lib.rs` |
| Collector | Loads BTF and the probes, attaches them to the rollup process, reads the ring buffer and counters, matches events to transactions, writes both result files. Runs as its own privileged process. | `collector/src/main.rs`, `collector/src/report.rs` |
| Run results | `trace.json` (Chrome Trace Event Format) and `summary.json` (seven metrics, p50/p90/p99, settings, versions, complete flag). | `runs/<time>/` |
| Surfpool | The local chain: runs the program, holds locked SOL, confirms or refuses settlement. Not ours. | external |
| Firefox Profiler | Draws the trace. Not ours. | external |

Only the collector holds `CAP_BPF`/`CAP_PERFMON` (through `sudo`). The rollup, client
and chain run unprivileged. The settlement program is the only code that moves
locked SOL, and only the sequencer key may sign `exit`.

## One transfer, step by step

1. **Get a blockhash.** The client calls `GET /blockhash`. The API asks the
   sequencer, which returns one from its recent-blockhash queue and records it, as a
   validator does.
2. **Sign and submit.** The client builds a v1 System `transfer`, signs it, and
   posts the wire bytes to `POST /submit` (base64 JSON). The markers around decode
   and validate receive the wire bytes; the later markers receive the signature.
3. **Decode.** `Sequencer::decode` deserializes the transaction with `wincode` and
   applies the packet and version limits. `rollup_mark_begin/decode` and
   `..._end/decode` bracket it.
4. **Validate.** Signature check, durable nonce and blockhash checks, fee-payer
   checks. Rejects v0 and anything malformed or already processed.
5. **Join check.** Both the payer and the recipient must be joined wallets.
6. **Budget.** Compute-unit limit, fee and rent checks, using Agave's fee and
   budget types.
7. **Execute.** `solana-svm`'s `TransactionBatchProcessor` runs the System program
   against a snapshot of the accounts; the callback in `rollup/src/store.rs` serves
   account data. Nothing is written yet.
8. **Commit.** Balances and the receipt are written to state under one lock, and
   the fee is charged. `summary` counts a failed transaction as failed, but its
   fee is still paid.
9. **Measure.** Each begin/end marker pair becomes a duration event on the rollup
   thread in `trace.json`, labelled with the signature. Between steps, the
   scheduler tracepoints add off-CPU and CPU-wait spans; on the way in,
   `sock_def_readable`/`tcp_recvmsg` add the kernel queue delay, and the TC
   classifier counts loopback ingress.

## Joining and leaving

**Join.** The wallet signs a `commit` transaction to the settlement program, which
moves everything above the rent reserve into the Treasury PDA and opens a
Commitment PDA at the same wallet address. The client then calls `POST /join`; the
sequencer records the same lamport amount as the rollup balance. The rollup trusts
the chain's commitment, so it does not re-read it on every transfer.

**Leave.** The client calls `POST /exit`. On the sequencer thread, `exit` reads the
final balance, calls `Settlement::exit` (JSON-RPC, signed by the sequencer key), and
waits for confirmation. Only then does it remove the wallet from state. A failed or
unanswered chain call leaves the wallet and its balance in place; the holder can
retry. `trace.json` holds one `settle` span per leaving wallet, which is metric 6.

## Deployment

Everything except the chain and the browser runs in one Lima VM:

| Where | What |
|---|---|
| Kernel | eBPF probes, ring buffer, counter maps |
| User space, VM | Client, rollup, collector (privileged), run results |
| macOS host | Surfpool, the settlement program it runs, Firefox Profiler |

The VM reaches Surfpool at `host.lima.internal:8899`. This is a deliberate change
from the original plan: Surfpool 1.10 has no Linux arm64 build. The cost is that
metric 6 and metric 7 include the VM's virtual network. See `DECISIONS.md` §3.

## Keeping the model true

- `architecture/workspace.dsl` is the Structurizr C4 model: context, containers,
  components, two dynamic flows and deployment. It validates with
  `structurizr validate` and inspects with no errors.
- This file is the plain-language view of the same model, plus source paths.
- Before changing either, check the route list in `rollup/src/api.rs`, the `Request`
  enum in `rollup/src/sequencer.rs`, and the attach list in `collector/src/main.rs`.
