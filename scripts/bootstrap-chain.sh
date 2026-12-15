#!/usr/bin/env bash
# Fresh local chain on the Mac: start Surfpool, deploy the program, fund the
# keys, initialize settlement. Run from the project root. Linux arm64 has no
# Surfpool binary, so the chain runs on the Mac and the VM reaches it as
# host.lima.internal:8899.
set -euo pipefail
export PATH="$HOME/.local/share/solana/install/active_release/bin:$PATH"
URL=http://127.0.0.1:8899
# The same chain as the VM sees it: 127.0.0.1 inside the VM is the VM itself.
VM_URL=http://host.lima.internal:8899
PROGRAM_ID=$(sed -n 's/^settlement = "\(.*\)"/\1/p' Anchor.toml)

pkill -f "surfpool start" 2>/dev/null || true
sleep 1
mkdir -p target/scenario
# Run from a folder without Anchor.toml: in a project folder Surfpool tries to
# deploy the programs interactively. We deploy explicitly below.
(cd target/scenario && nohup surfpool start --no-tui --offline > surfpool.log 2>&1 &)
# `getHealth` answers before the RPC is ready to take transactions, so wait for a
# method that has to read chain state.
for _ in $(seq 1 60); do
  curl -sf -X POST -H 'content-type: application/json' \
    -d '{"jsonrpc":"2.0","id":1,"method":"getVersion"}' "$URL" >/dev/null && break
  sleep 1
done

mkdir -p keys
for k in payer sequencer fee-payer wallet-a wallet-b; do
  [ -f "keys/$k.json" ] || solana-keygen new --no-bip39-passphrase -s -o "keys/$k.json" >/dev/null
done

solana airdrop 100 -u "$URL" -k keys/payer.json >/dev/null
deploy() {
  solana program deploy target/deploy/settlement.so \
    --program-id target/deploy/settlement-keypair.json \
    --keypair keys/payer.json -u "$URL" >/dev/null
}
deploy || {
  echo "deploy failed; retrying once against the same chain" >&2
  sleep 3
  deploy
}

for k in fee-payer wallet-a wallet-b; do
  solana transfer -u "$URL" -k keys/payer.json "$(solana address -k keys/$k.json)" 5 \
    --allow-unfunded-recipient >/dev/null
done

SEQ=$(solana address -k keys/sequencer.json)
# The client runs in the VM, so it needs the address the VM reaches the chain on.
# `cargo run` builds it there if needed, instead of requiring a separate step.
limactl shell --tty=false default -- bash -lc "cd '$PWD' && cargo run --quiet -p client -- initialize keys/payer.json $SEQ $PROGRAM_ID $VM_URL"
