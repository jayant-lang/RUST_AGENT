#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
STORAGE_DIR="$ROOT_DIR/dashboard/storage"

stop_pid_file() {
  local name="$1"
  local pid_file="$STORAGE_DIR/${name}.pid"
  if [[ -f "$pid_file" ]]; then
    local pid
    pid="$(cat "$pid_file")"
    if [[ -n "$pid" ]]; then
      sudo kill -9 "$pid" 2>/dev/null || kill "$pid" 2>/dev/null || true
      echo "Stopped $name (pid $pid)"
    fi
    rm -f "$pid_file"
  fi
}

stop_pid_file backend
stop_pid_file agent
stop_pid_file dashboard

echo "Local services stopped."
