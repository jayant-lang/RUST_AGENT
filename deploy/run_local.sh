#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
STORAGE_DIR="$ROOT_DIR/dashboard/storage"
mkdir -p "$STORAGE_DIR"

export PATH="$PATH:$HOME/.cargo/bin"

if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo not found. Install Rust toolchain first."
  exit 1
fi

if ! command -v python3 >/dev/null 2>&1; then
  echo "python3 not found. Install python3 first."
  exit 1
fi

if ! command -v curl >/dev/null 2>&1; then
  echo "curl not found. Install curl first."
  exit 1
fi

echo "Building backend and agent as $USER..."
(cd "$ROOT_DIR/saas_server" && cargo build)
(cd "$ROOT_DIR" && cargo build)

echo "Starting backend on 127.0.0.1:8080"
(
  cd "$ROOT_DIR/saas_server"
  ./target/debug/saas_server > "$STORAGE_DIR/backend.log" 2>&1
) &
echo $! > "$STORAGE_DIR/backend.pid"

sleep 1

echo "Starting agent on 127.0.0.1:9090"
(
  cd "$ROOT_DIR"
  sudo ./target/debug/patch-agent > "$STORAGE_DIR/agent.log" 2>&1
) &
echo $! > "$STORAGE_DIR/agent.pid"

sleep 2

echo "Configuring agent backend URL"
curl -sS -X POST "http://127.0.0.1:9090/config" \
  -H "Content-Type: application/json" \
  -d '{"backend_url":"http://127.0.0.1:8080"}' >/dev/null || true

echo "Starting dashboard static server on 127.0.0.1:5173"
(
  cd "$ROOT_DIR/dashboard"
  python3 -m http.server 5173 > "$STORAGE_DIR/dashboard.log" 2>&1
) &
echo $! > "$STORAGE_DIR/dashboard.pid"

cat <<EOF
All services started.
- Backend:   http://127.0.0.1:8080/health
- Agent:     http://127.0.0.1:9090/health
- Dashboard: http://127.0.0.1:5173/index.html

Logs:
- $STORAGE_DIR/backend.log
- $STORAGE_DIR/agent.log
- $STORAGE_DIR/dashboard.log
EOF
