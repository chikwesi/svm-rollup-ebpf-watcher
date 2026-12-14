#!/usr/bin/env bash
# Starts the rollup in the background from the project root (inside the VM).
set -euo pipefail
source scripts/rollup-env.sh
nohup ./target/debug/rollup > runs/rollup.log 2>&1 &
echo $! > runs/rollup.pid
sleep 1
curl -sS http://127.0.0.1:8080/ || { cat runs/rollup.log; exit 1; }
echo
