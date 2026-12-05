#!/usr/bin/env bash
# Build the current API source using the dependency cache from test-code.sh.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/common.sh"
require_docker
require_env
require_command python3

CACHE_VOLUME="${CARGO_REGISTRY_VOLUME:-device-api-test-registry}"
if ! docker volume inspect "$CACHE_VOLUME" >/dev/null 2>&1; then
  echo "Cargo cache volume $CACHE_VOLUME does not exist. Populate it with test-code.sh using working registry access, or use the normal build.sh." >&2
  exit 1
fi
# Cargo is offline; uncached base images or OS packages may still need the network.
docker image inspect rust:1.90-bookworm >/dev/null
IMAGE_NAME="$(compose config --format json | python3 -c 'import json,sys; c=json.load(sys.stdin); print(c["services"]["api"].get("image") or c["name"] + "-api")')"
BUILD_WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/driver-api-cached-build.XXXXXXXX")"
trap 'rm -rf -- "$BUILD_WORK_DIR"' EXIT
mkdir "$BUILD_WORK_DIR/registry"

# Preserve the existing registry cache and create only user-owned temporary files.
docker run --rm --pull never --user 0 \
  --env "EXPORT_UID=$(id -u)" --env "EXPORT_GID=$(id -g)" \
  --mount "type=volume,src=$CACHE_VOLUME,dst=/registry,readonly" \
  --mount "type=bind,src=$BUILD_WORK_DIR/registry,dst=/out" \
  rust:1.90-bookworm sh -c 'cp -R /registry/. /out/ && chmod -R a+rX /out && chown -R "$EXPORT_UID:$EXPORT_GID" /out'

# Reuse the actual Dockerfile, including every runtime layer. Only the Cargo RUN
# instruction gains a read-only registry mount and the offline flag.
python3 - "$PROJECT_ROOT/Dockerfile" "$BUILD_WORK_DIR/Dockerfile" <<'PY'
from pathlib import Path
import sys
source = Path(sys.argv[1]).read_text()
lines = source.splitlines()
matches = [i for i, line in enumerate(lines) if 'cargo build --locked ' in line]
if len(matches) != 1:
    sys.exit('Expected one locked Cargo build instruction in Dockerfile; cached build needs updating.')
i = matches[0]
lines[i] = lines[i].replace('cargo build --locked ', 'cargo build --locked --offline ', 1)
# The preceding RUN may carry other BuildKit mounts; preserve those unchanged.
run = next((j for j in range(i, -1, -1) if lines[j].startswith('RUN ')), None)
if run is None:
    sys.exit('No RUN instruction found for the Cargo build.')
lines[run] = lines[run].replace('RUN ', 'RUN --mount=from=cargo-registry,target=/usr/local/cargo/registry,ro ', 1)
Path(sys.argv[2]).write_text('\n'.join(lines) + '\n')
PY

docker build --network host --progress plain \
  --build-context "cargo-registry=$BUILD_WORK_DIR/registry" \
  --build-arg "CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-1}" \
  -f "$BUILD_WORK_DIR/Dockerfile" -t "$IMAGE_NAME" "$@" "$PROJECT_ROOT"
echo "Built $IMAGE_NAME using cached Cargo dependencies. Running containers were not restarted."
echo "Next: $SCRIPT_DIR/run.sh"
