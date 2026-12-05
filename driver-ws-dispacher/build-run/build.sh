#!/usr/bin/env bash
set -euo pipefail

PROJECT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd -- "$PROJECT_DIR"

command -v docker >/dev/null 2>&1 || { echo 'Docker is required.' >&2; exit 1; }
docker compose version >/dev/null
docker info >/dev/null

if [[ ! -f .env ]]; then
  (umask 077; cp -- .env.example .env)
  echo 'Created .env from the template. Configure it before running the service.'
fi

docker compose --env-file .env -f compose.yaml build "$@" driver-ws-dispacher
echo 'Build complete. Start with ./build-run/run.sh.'
