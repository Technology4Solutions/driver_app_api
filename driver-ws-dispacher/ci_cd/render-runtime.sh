#!/usr/bin/env bash
# Render secrets without requiring Python or shared host workspace paths on Jenkins.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
output=${1:?Usage: render-runtime.sh OUTPUT_FILE}
umask 077
temporary=$(mktemp "${output}.XXXXXXXX")
trap 'rm -f -- "$temporary"' EXIT
docker run --rm -i --network none \
  --env DATABASE_URL --env DB_HOST --env DB_PORT --env DB_NAME --env DB_USER --env DB_PASSWORD \
  --env SCHOOL_BUS_DATASOURCE_URL --env SCHOOL_BUS_DATASOURCE_USERNAME --env SCHOOL_BUS_DATASOURCE_PASSWORD \
  --env DISPATCHER_USERNAME --env DISPATCHER_PASSWORD \
  python:3.12-slim-bookworm sh -c 'python3 - /tmp/runtime.env && cat /tmp/runtime.env' \
  < ci_cd/runtime_config.py > "$temporary"
chmod 600 "$temporary"
mv -f -- "$temporary" "$output"
