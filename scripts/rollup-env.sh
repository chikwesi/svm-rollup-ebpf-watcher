# Environment for the rollup, for use inside the Lima VM.
# The local chain runs on the author's Mac (Surfpool has no arm64 Linux build),
# reachable from the VM as host.lima.internal.
export ROLLUP_BIND=127.0.0.1:8080
export ROLLUP_CLUSTER_URL=http://host.lima.internal:8899
export ROLLUP_SETTLEMENT_PROGRAM_ID=8kghxCa5NQVRqhVXggfh8Gnqjk4vDEmLeNGu3eLMeLyL
export ROLLUP_SETTLEMENT_SEQUENCER_KEYPAIR="$PWD/keys/sequencer.json"
export ROLLUP_SETTLEMENT_FEE_PAYER_KEYPAIR="$PWD/keys/fee-payer.json"
export RUST_LOG=info
