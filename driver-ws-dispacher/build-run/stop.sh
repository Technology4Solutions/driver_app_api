#!/usr/bin/env bash
set -euo pipefail

PROJECT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd -- "$PROJECT_DIR"

command -v docker >/dev/null 2>&1 || { echo 'Docker is required.' >&2; exit 1; }
[[ -f .env ]] || { echo 'Missing .env. Restore the project configuration before stopping with Compose.' >&2; exit 1; }
docker compose version >/dev/null

docker compose --env-file .env -f compose.yaml stop "$@" driver-ws-dispacher
echo 'Dispatcher stopped. The container and configuration are preserved.'
echo 'Start again with ./build-run/run.sh.'
