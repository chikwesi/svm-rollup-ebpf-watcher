# Decisions

One section per significant decision: the choice, the options, why, what it cost.

## 1. Agave SVM crates: 4.4.1

- **Options:** 4.4.1 (what `Basic_Rollup` uses), or the latest 4.5.0.
- **Choice:** all Agave crates pinned to `=4.4.1` in the rollup, with the same
  inactive-feature snapshot as the sample.
- **Why:** the sample proved this combination runs the System program transfer path;
  the first version needs a working SVM, not the newest one.
- **Cost:** one version behind; bumping means re-checking the feature snapshot.
- **Would change if:** a fix or feature in 4.5 is needed.

## 2. Anchor 1.2.2 and the program id derived from the keypair

- **Choice:** `anchor-lang` 1.2.2 (latest stable). The `declare_id!` in
  `programs/settlement/src/lib.rs` (and `Anchor.toml`) is the public key of
  `target/deploy/settlement-keypair.json`, produced by `cargo build-sbf`.
- **Why:** the deployed program must match the id the rollup and clients use.
- **Cost:** the keypair must be kept; a new one means a new id in three places.

## 3. Surfpool runs on the macOS host, not inside the Lima VM

- **Options:** Surfpool inside the VM (decided in the architecture), or on the Mac.
- **What happened:** Surfpool 1.10 publishes no Linux arm64 binary, and building
  from source in the VM failed (`openssl-sys`). Anza publishes no arm64 Linux
  Solana CLI either, so deploying the program needs the macOS toolchain.
- **Choice for now:** Surfpool runs on the Mac (`scripts/bootstrap-chain.sh`), and
  the rollup in the VM reaches it at `host.lima.internal:8899`.
- **Cost:** the settlement round trip (metric 6) and TCP health (metric 7) include
  the VM's virtual network to the Mac. They are comparable between runs on the same
  setup, but are not pure "same kernel" numbers.
- **Would change if:** an arm64 Linux Surfpool build exists, or the VM runs x86_64.

## 4. The Anchor program is built on the Mac

- **Why:** `cargo-build-sbf` exists only in the macOS/Anza toolchain here. The
  resulting `.so` is SBF and runs in Surfpool wherever it runs.
- **Cost:** two environments; the build step is not inside the VM scripts.

## 5. Lima home mount made writable

- **Why:** the VM's home mount is read-only by default and the project builds into
  `target/` inside it. `~/.lima/default/lima.yaml` now sets `writable: true`.

## 6. Transaction format: v1 only in the client

- **Choice:** the client signs v1 messages carrying their own compute limit.
- **Why:** v0 needs an address-lookup loader the rollup does not have; v1 is the
  format the sample's SVM setup accepts.
- **Cost:** legacy/v0 clients cannot pay; the rollup's decode path still accepts
  them but `validate` refuses v0.

## 8. Marker functions must not be folded

- **What happened:** in the release build the two empty marker functions were
  merged into one address (identical code folding), so both uprobes fired on every
  call. Each step was counted twice and paired across transactions (decode "p90
  52 ms").
- **Choice:** each marker passes its own constant to `black_box`, so the bodies
  differ; `cargo xtask run` refuses to measure if `nm` shows the two symbols at
  one address.
- **Cost:** one extra constant per call; negligible.

## 9. Transactions are matched by signature and order, not only by signature

- **Options:** match every step by the signature argument; or by thread and order.
- **Choice:** decode and validate run before the signature is parsed, so their
  markers carry the wire bytes (for v1 the first byte is a version prefix, not the
  signature). The collector groups the steps between one decode and the next on
  the sequencer thread and labels them with the execute step's signature. This is
  safe because the sequencer runs one transaction at a time on one thread.
- **Cost:** would need revisiting if the sequencer ever ran transactions in
  parallel.

## 10. Kernel queue delay: per socket, cleared on close

- **Choice:** `sock_def_readable` records when data first arrives on a socket;
  `tcp_recvmsg` by a rollup thread ends the wait; `tcp_close` forgets the entry.
- **Why the close probe:** without it, a socket closed with unread data left a
  timestamp behind, the kernel reused the memory for a new socket, and the new
  socket showed seconds of "delay" (p99 6.4 s before, 232 µs after).
- **Cost:** three kprobes on kernel functions whose names can change between
  kernel versions; the collector reports "no data" if one cannot attach.

## 11. The sequencer depends on a settlement trait

- **Choice:** `SettlementChain` (two methods) is defined next to its consumer; the
  real client implements it, and tests use a chain that fails on purpose.
- **Why:** proves "a failed leave keeps the wallet and can be retried" without
  breaking a real chain.
- **Cost:** one `Box<dyn>` call per join and per leave; nothing on the transfer path.

## 12. Settlement-program tests live in their own workspace

- **Why:** LiteSVM 0.18 uses the v3 Solana crates; the rollup pins Agave 4.4.1.
  One workspace cannot resolve both. `cargo xtask verify` runs both.

## 7. Build environment variables in the VM

- `ZSTD_SYS_USE_PKG_CONFIG=1` (with `libzstd-dev`) and `TMPDIR=$HOME/tmp`:
  `/tmp` is a 2 GiB tmpfs that fills while linking Solana crates.
