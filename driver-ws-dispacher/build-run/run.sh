#!/usr/bin/env bash
set -euo pipefail

PROJECT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd -- "$PROJECT_DIR"

command -v docker >/dev/null 2>&1 || { echo 'Docker is required.' >&2; exit 1; }
[[ -f .env ]] || { echo 'Missing .env. Copy .env.example to .env and configure it first.' >&2; exit 1; }
docker compose version >/dev/null
docker info >/dev/null

docker compose --env-file .env -f compose.yaml up --no-build -d "$@" driver-ws-dispacher
docker compose --env-file .env -f compose.yaml ps
echo 'Start requested with host networking; both dispatcher listeners bind to localhost.'
echo 'Check database connectivity and startup logs: docker compose logs --tail=50 -f driver-ws-dispacher'
echo 'Stop: ./build-run/stop.sh'
