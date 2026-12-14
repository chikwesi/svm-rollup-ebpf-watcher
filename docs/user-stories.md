# SVM rollup observability capstone: user stories

## Summary

A rollup operator sees one number from outside, "the request took X ms", and
cannot tell whether that time went to the network, the kernel, waiting for a CPU,
the rollup's own work or the trip to the chain. This project builds a new SVM rollup
for SOL transfers, with settlement on a local chain, and measures every part of a
transaction's path while it runs. The first version proves the whole path: wallets
join the rollup, pay each other under a steady load, leave with their final
balances, and the operator gets one timeline and one summary that show where the
time went.

## Roles

- **Wallet holder:** locks SOL into the rollup, pays other wallets inside it, and
  later leaves with the balance it ended up with.
- **Rollup operator:** runs the rollup, sets up settlement once, starts measurement
  runs and reads their results. Holds the sequencer key that alone may settle.
- **Local chain** (acts on its own): holds the locked SOL, runs the settlement
  rules, and confirms or refuses each settlement transaction.

## Notes

**Amounts.** Every amount is in whole lamports (1 SOL = 1,000,000,000 lamports).
A rollup transfer costs 5,000 lamports per signature, paid from the payer's rollup
balance. Chain fees are separate (see story "Set up settlement").

**Trusted operator.** The chain cannot check that a final balance is the true
rollup balance; it trusts the operator's sequencer key. It only checks that the key
is right and that enough locked SOL is there to pay. This is a known limit, not a
promise of safety against a dishonest operator.

**One address in and out.** A wallet uses the same address on the chain and in the
rollup. While it is in the rollup, it cannot spend its locked SOL on the chain.

**Measuring never changes the result.** Every transaction gets the same outcome
and the same balances whether measurement is on or off.

**The seven metrics.** Every run reports, for the rollup's machine:

1. traffic arriving: packets, bytes, drops;
2. time a request waits in the kernel before the rollup reads it;
3. time per rollup step: decode, validate, execute, commit;
4. time rollup threads spend not running (off-CPU);
5. time a ready rollup thread waits for a CPU;
6. round trip of each settlement call to the local chain;
7. connection health: resent packets and connection problems.

**Normal load.** One fixed scenario, the same in every run (see "Measurable limits").

## Lifecycle

A wallet: **outside** → joined (SOL locked on the chain, same balance in the rollup)
→ pays and is paid → leaving → **left** (final balance paid back on the chain).
If the chain refuses or does not answer while leaving, the wallet stays joined and
can try again.

A transfer: submitted → **refused** (never charged, no receipt) or **executed** or
**failed** (both charged the fee and given a receipt; a failed one changes nothing
else).

A measurement run: started → wallets join → load runs → wallets leave →
**complete** or **incomplete** → results saved.

## Stories

The author delegated the open choices to the sample implementation `Basic_Rollup`
(see Decisions). Lines marked *Added* are my own proposals, not taken from the
sample; keep, change or drop them.

### Rollup operator

1. **Set up settlement.** As an operator, I set up settlement on the local chain
   once, naming my sequencer key, so that wallets can join and only I can settle.
   I see that settlement is ready.
   - Setting up a second time fails, and the first setup stays.
   - A separate fee-payer wallet pays every chain fee: for setup, joining and
     leaving. The operator funds it.
   - Fails when the local chain does not answer: nothing is set up, and the operator
     sees why.

2. **Start a measurement run.** As an operator, I start one run of the normal-load
   scenario, to measure the rollup in the same conditions every time. When it ends,
   I see whether it is complete and where its results are.
   - A run goes through the whole path: wallets join, pay each other, and leave.
   - Each run gets its own folder, named by date and time, and never overwrites an
     earlier one.
   - The results record the scenario's settings and the versions of the rollup and
     the local chain.
   - Fails when the rollup or the measurement cannot start: no results are saved,
     and the operator sees which part failed.
   - Fails when some measurements were lost during the run: the run is marked
     incomplete, and each affected metric says so.

3. **See where the time went.** As an operator, I open a run's timeline in the
   Firefox Profiler and read its summary, to find which part of a transaction's
   path takes the time. The timeline shows each rollup thread over time with its
   steps, its waits and each settlement call. The summary gives all seven metrics.
   - Every duration has a unit. Every time metric gives p50, p90 and p99.
   - Counts, such as packets, are in the summary even when they are not on the
     timeline.
   - A metric with no data says "no data", never 0.
   - Example: in the summary, "execute, p99: 180 µs" next to "waiting for a CPU,
     p99: 2.1 ms" tells the operator the thread waits longer than it works.

### Wallet holder

1. **Join the rollup.** As a wallet holder, I lock my SOL on the local chain, to use
   it in the rollup. The rollup then shows the same balance at the same address.
   - I sign; the operator's fee payer pays the chain fee.
   - Everything above the small reserve an empty account must keep on the chain is
     locked.
   - Fails when the wallet has already joined: nothing changes.
   - Example: a wallet with 1.000650240 SOL joins; 1 SOL (1,000,000,000 lamports)
     is locked, 650,240 lamports stay as its reserve, and the rollup shows
     1,000,000,000.

2. **Pay another wallet.** As a wallet holder, I send SOL to another joined wallet
   in the rollup, to pay it. I get a receipt saying executed or failed, and the fee.
   - Only wallets that have joined can pay or be paid.
   - A failed transfer pays its fee and changes nothing else.
   - Fails when the transfer is malformed, unsigned, not a plain SOL transfer, or
     sent twice: it is refused, no fee is charged, and no balance changes.
   - Fails when the payer or the receiver has not joined: refused, no fee.
   - Fails when the payer cannot cover the fee: refused.
   - Example: Alice (1,000,000,000) pays Bob 100,000,000. Receipt: executed, fee
     5,000. Alice: 899,995,000. Bob: his balance + 100,000,000.

3. **Check a payment.** As a wallet holder, I look up a payment by its signature,
   or a wallet's balance, to confirm what happened.
   - Fails when the signature or wallet is unknown: "not found".

4. **Leave the rollup.** As a wallet holder, I ask to leave, to get my final rollup
   balance back on the local chain. I get the chain transaction's signature.
   - The final balance is paid on top of the reserve that stayed on the chain, and
     the wallet becomes an ordinary wallet again.
   - The rollup removes the wallet only after the chain has confirmed. If the chain
     refuses or does not answer, the wallet stays in the rollup with its balance,
     and I can try again.
   - Any wallet can leave first; the SOL comes from everything locked, not from the
     wallets that paid it.
   - Fails when the wallet has not joined: refused.
   - Example: Bob leaves with 1,100,000,000 in the rollup; on the chain he receives
     1,100,000,000 on top of his 650,240 reserve.

### Local chain

1. **Hold and release locked SOL.** The local chain keeps all locked SOL in one
   place. It pays a leaving wallet only when the operator's sequencer key signed
   the request and enough locked SOL is there; otherwise it refuses and nothing
   moves.

## Rules that always hold

- Only the operator's sequencer key can pay out locked SOL.
- No balance exists in the rollup without SOL locked behind it on the chain.
- A wallet is never paid out twice for one stay in the rollup.
- Rollup fees stay with the locked SOL; they are never paid out to a wallet.
- Measurement never changes a transaction's outcome or any balance.

## Measurable limits

- *Added:* Normal load is 10 wallets joining, then 20 transfers per second for 60
  seconds between random pairs of them (1,200 transfers), then all 10 leaving. Run
  on the Lima VM (4 CPUs, 4 GiB) with the rollup and local chain on the same VM.
- *Added:* Measurement cost: the same scenario with measurement on and off must
  differ by less than 5% in median transfer time, measured by the load sender.
- No speed target is promised. The project reports what it measures under the
  scenario above.

## Not in this version

- Flood or attack scenarios; only normal load.
- A live dashboard; results are files read in the Firefox Profiler.
- Sending through a fast path that skips the kernel (XDP / AF_XDP), and UDP.
- Measurements beyond the seven: lock waiting, disk time, system call counts.
- Any program other than SOL transfers in the rollup.
- Keeping rollup balances across a rollup restart (see "Not this system's job" for
  what the chain still keeps).
- Proving balances to the chain; the operator is trusted.
- SOL that arrives at a joined wallet's chain address after it joined: it is not
  counted and stays there.

## Not this system's job

- Drawing the timeline: the Firefox Profiler.
- Consensus, blocks and validators: the local chain.
- Recovering rollup balances after the rollup crashes: nobody in this version; the
  locked SOL stays safe on the chain, but nobody can release it until the operator
  restores the balances.

## Decisions

- 2026-12-14: the rollup is new; `Basic_Rollup` is a reference, not copied.
  Reason: the author wants to build the rollup.
- 2026-12-14: Surfpool in the Lima VM is the local chain; program tests run without
  a chain. Reason: Surfpool needs no validator setup; the UDP path that would have
  needed a validator was dropped.
- 2026-12-14: no XDP send path; measurement only observes. Reason: no UDP target,
  since Agave's transaction port accepts QUIC only.
- 2026-12-14: seven metrics, normal load only, results as a Firefox Profiler
  timeline plus a summary per run. Reason: chosen by the author.
- 2026-12-14: the author delegated every remaining choice to the sample
  implementation. Taken from `Basic_Rollup` and its settlement decisions:
  - SOL transfers only, answered when executed;
  - join by locking SOL at the same address; one shared pool; leaving pays the
    final balance, per wallet, on the wallet's request;
  - only joined wallets may pay or be paid;
  - the operator's sequencer key alone settles; a separate fee payer pays chain
    fees;
  - remove the wallet locally only after the chain confirms;
  - rollup state is in memory and lost on restart.
  Reason: proven in the week-3 settlement task; the capstone's new work is the
  measurement, not a new settlement design.
- 2026-12-14: settlement happens when a wallet leaves, not in batches, so every
  run measures it (metric 6) by having all wallets leave at the end. Reason:
  follows the sample, and settles the conflict between manual settlement and
  metric 6.
