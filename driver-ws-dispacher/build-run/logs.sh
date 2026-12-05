#!/usr/bin/env bash
set -euo pipefail

PROJECT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd -- "$PROJECT_DIR"

command -v docker >/dev/null 2>&1 || { echo 'Docker is required.' >&2; exit 1; }
[[ -f .env ]] || { echo 'Missing .env. Configure the project before viewing logs.' >&2; exit 1; }
docker compose version >/dev/null

# Follow recent logs by default; forward additional Compose logs options.
docker compose --env-file .env -f compose.yaml logs --follow --tail=100 "$@" driver-ws-dispacher
