#!/bin/zsh

set -e

SCRIPT_DIR="${0:A:h}"
MONITOR_DIR="$SCRIPT_DIR/monitor"
CARGO="${HOME}/.cargo/bin/cargo"

if [[ ! -f "$CARGO" ]]; then
  echo "cargo not found at $CARGO"
  exit 1
fi

echo "Building monitor..."
cd "$MONITOR_DIR"
"$CARGO" build --release 2>&1 | grep -E "^error|Compiling monitor|Finished"

echo "Starting Polymarket BTC 5m monitor (Ctrl+C to stop)"
echo "DB: $MONITOR_DIR/polymarket.db"
echo ""

exec "$MONITOR_DIR/target/release/monitor"
