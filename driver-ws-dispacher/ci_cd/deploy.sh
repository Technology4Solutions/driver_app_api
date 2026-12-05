#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
client= environment= version= location=CLOUD_CONTAINER cloud_container= cloud_service= force=false mode=all
while (($#)); do
  case "$1" in
    --client) client=${2:?}; shift 2 ;;
    --env) environment=${2:?}; shift 2 ;;
    --version) version=${2:?}; shift 2 ;;
    --location) location=${2:?}; shift 2 ;;
    --cloud-container) cloud_container=${2:?}; shift 2 ;;
    --cloud-service) cloud_service=${2:?}; shift 2 ;;
    --force) force=true; shift ;;
    --all) mode=all; shift ;;
    --app) mode=app; shift ;;
    --clean) mode=clean; shift ;;
    *) echo "Unknown argument: $1" >&2; exit 1 ;;
  esac
done
[[ "$client" =~ ^[A-Za-z0-9_]+$ ]] || { echo 'Invalid CLIENT' >&2; exit 1; }
[[ "$environment" == DEV || "$environment" == PROD ]] || { echo 'ENVIRONMENT must be DEV or PROD' >&2; exit 1; }
[[ "$version" =~ ^[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}$ ]] || { echo 'Invalid image version' >&2; exit 1; }
[[ "$location" == HOST || "$location" == CLOUD_CONTAINER ]] || { echo 'Invalid listener location' >&2; exit 1; }
for identifier in "$cloud_container" "$cloud_service"; do
  [[ -z "$identifier" || "$identifier" =~ ^[A-Za-z0-9][A-Za-z0-9_.-]*$ ]] || { echo 'Invalid Cloud container/service identifier' >&2; exit 1; }
done
command -v flock >/dev/null
command -v docker >/dev/null
docker compose version >/dev/null
mkdir -p .deployment
chmod 700 .deployment
exec 9>.deployment/deploy.lock
flock -n 9 || { echo 'Another dispatcher deployment is running' >&2; exit 1; }
[[ -f .deployment/candidate.env ]] || { echo 'Missing private .deployment/candidate.env from Jenkins' >&2; exit 1; }
chmod 600 .deployment/candidate.env
export COMPOSE_PROJECT_NAME="driver-ws-dispacher-${client,,}-${environment,,}"
export DISPATCHER_IMAGE="reaxiumapps/driver-ws-dispacher:$version"
export RUNTIME_ENV_FILE="$PWD/.deployment/candidate.env"
export DISPATCHER_NETWORK_MODE=host
export DISPATCHER_HTTP_BIND=127.0.0.1:8082 DISPATCHER_WS_BIND=127.0.0.1:8585

if [[ "$location" == CLOUD_CONTAINER ]]; then
  if [[ -n "$cloud_service" && -n "$cloud_container" ]]; then
    echo 'Specify only one of --cloud-service or --cloud-container' >&2; exit 1
  fi
  if [[ -n "$cloud_service" ]]; then
    cloud_container=$(docker ps --filter "label=com.docker.swarm.service.name=$cloud_service" --format '{{.ID}}')
  fi
  [[ -n "$cloud_container" && "$cloud_container" != *$'\n'* ]] || {
    echo 'Identify exactly one running Cloud container on this host with --cloud-service or --cloud-container' >&2; exit 1;
  }
  [[ $(docker inspect --format '{{.State.Running}}' "$cloud_container") == true ]] || { echo 'Cloud container is not running' >&2; exit 1; }
  cloud_id=$(docker inspect --format '{{.Id}}' "$cloud_container")
  export DISPATCHER_NETWORK_MODE="container:$cloud_id"
  # Use Cloud's existing network address and port mappings. No new ports added.
  export DISPATCHER_HTTP_BIND=0.0.0.0:8082 DISPATCHER_WS_BIND=0.0.0.0:8585
fi
compose() { docker compose --project-directory "$PWD" -f ci_cd/compose.deploy.yaml "$@"; }
# Compose 2.30+ is required for env_file format: raw. Validate before changes.
compose config --quiet
existing=$(compose ps -a -q dispatcher)
[[ "$existing" != *$'\n'* ]] || { echo 'Expected at most one dispatcher container' >&2; exit 1; }
previous_image=
if [[ -n "$existing" ]]; then
  previous_image=$(docker inspect --format '{{.Image}}' "$existing")
  [[ -f .deployment/runtime.env ]] || { echo 'Existing dispatcher has no saved runtime configuration; restore it before deployment' >&2; exit 1; }
  cp -- .deployment/runtime.env .deployment/previous.env
  chmod 600 .deployment/previous.env
fi
if [[ "$mode" == app && -z "$existing" ]]; then
  echo 'APPLICATION_ONLY requires an existing dispatcher; use FULL_STACK for the first deployment' >&2; exit 1
fi
# Pull before stopping the old Rust container. Never stop PHP or change Cloud.
docker pull "$DISPATCHER_IMAGE"
started=false
recover() {
  local result=$?
  if ((result != 0)) && $started; then
    echo 'Dispatcher deployment failed; checking candidate health.' >&2
    compose ps >&2 || true
    if [[ -n "$previous_image" ]]; then
      echo 'Restoring the previous Rust image and runtime configuration.' >&2
      export DISPATCHER_IMAGE="$previous_image" RUNTIME_ENV_FILE="$PWD/.deployment/previous.env"
      if compose up --no-build --pull never -d --wait --wait-timeout 120 --force-recreate dispatcher; then
        cp -- .deployment/previous.env .deployment/runtime.env
        chmod 600 .deployment/runtime.env
        echo 'Previous Rust deployment restored.' >&2
      else
        echo 'Automatic rollback failed; inspect the dispatcher on the target host.' >&2
      fi
    else
      # A failed first deployment must not keep contending for legacy ports.
      compose stop dispatcher >&2 || true
      echo 'No previous Rust deployment exists. The old PHP service was not modified.' >&2
    fi
  fi
  exit "$result"
}
trap recover EXIT
started=true
if [[ "$mode" == clean ]]; then compose rm --stop --force dispatcher; fi
force_args=(); if $force; then force_args=(--force-recreate); fi
compose up --no-build --pull never -d --wait --wait-timeout 120 "${force_args[@]}" dispatcher
cp -- .deployment/candidate.env .deployment/runtime.env
chmod 600 .deployment/runtime.env
rm -f -- .deployment/candidate.env
started=false
compose ps
echo "Dispatcher ready: $client $environment version $version ($location)"
