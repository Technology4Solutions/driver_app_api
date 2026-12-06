#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
client= environment= version= force=false mode=all
while (($#)); do
  case "$1" in
    --client) client=${2:?}; shift 2 ;;
    --env) environment=${2:?}; shift 2 ;;
    --version) version=${2:?}; shift 2 ;;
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
command -v flock >/dev/null
command -v docker >/dev/null
[[ $(docker info --format '{{.Swarm.ControlAvailable}}') == true ]] || {
  echo 'Run deployment on a Docker Swarm manager, as for the driver API.' >&2; exit 1;
}
umask 077
mkdir -p .deployment
chmod 700 .deployment
exec 9>.deployment/deploy.lock
flock -n 9 || { echo 'Another dispatcher deployment is running' >&2; exit 1; }
[[ -f .deployment/candidate.env ]] || { echo 'Missing private .deployment/candidate.env from Jenkins' >&2; exit 1; }
chmod 600 .deployment/candidate.env
stack="driver-ws-dispacher-${client,,}-${environment,,}"
service="${stack}_dispatcher"
export DISPATCHER_IMAGE="reaxiumapps/driver-ws-dispacher:$version"
export DISPATCHER_NETWORK_ALIAS="$stack"
export DISPATCHER_NODE_ID
DISPATCHER_NODE_ID=$(docker node inspect self --format '{{.ID}}')
if ! docker network inspect my_reaxium_api_network >/dev/null 2>&1; then
  docker network create --driver overlay --attachable my_reaxium_api_network >/dev/null
fi
# Load the renderer's three literal values without executing or expanding them.
# Never source the file: passwords can contain shell metacharacters.
load_runtime() {
  local key value
  unset DATABASE_URL DISPATCHER_USERNAME DISPATCHER_PASSWORD
  while IFS='=' read -r key value || [[ -n "$key" ]]; do
    case "$key" in
      DATABASE_URL|DISPATCHER_USERNAME|DISPATCHER_PASSWORD) export "$key=$value" ;;
      *) echo 'Unexpected setting in dispatcher runtime configuration' >&2; return 1 ;;
    esac
  done < "$1"
  : "${DATABASE_URL:?Missing DATABASE_URL}" "${DISPATCHER_USERNAME:?Missing DISPATCHER_USERNAME}" "${DISPATCHER_PASSWORD:?Missing DISPATCHER_PASSWORD}"
}
load_runtime .deployment/candidate.env
existing=false
if docker service inspect "$service" >/dev/null 2>&1; then existing=true; fi
if [[ "$mode" == app ]] && ! $existing; then
  echo 'APPLICATION_ONLY requires an existing dispatcher; use FULL_STACK for the first deployment' >&2; exit 1
fi
if $existing; then
  [[ -f .deployment/runtime.env && -f .deployment/active-stack.yml ]] || {
    echo 'Existing dispatcher has no saved runtime configuration/stack for rollback' >&2; exit 1;
  }
  previous_image=$(docker service inspect --format '{{.Spec.TaskTemplate.ContainerSpec.Image}}' "$service")
  cp .deployment/runtime.env .deployment/previous.env
  cp .deployment/active-stack.yml .deployment/previous-stack.yml
fi
# Fail before changing a running service if the image is unavailable.
docker pull "$DISPATCHER_IMAGE"
wait_ready() {
  local deadline=$((SECONDS + 180)) state container health
  while ((SECONDS < deadline)); do
    state=$(docker service inspect --format '{{if .UpdateStatus}}{{.UpdateStatus.State}}{{end}}' "$service")
    case "$state" in paused|rollback_started|rollback_paused|rollback_completed) return 1 ;; esac
    container=$(docker ps --filter "label=com.docker.swarm.service.name=$service" --filter status=running --format '{{.ID}}')
    if [[ -n "$container" && "$container" != *$'\n'* && ( -z "$state" || "$state" == completed ) ]]; then
      health=$(docker inspect --format '{{if .State.Health}}{{.State.Health.Status}}{{end}}' "$container")
      if [[ "$health" == healthy ]]; then return 0; fi
    fi
    sleep 3
  done
  echo 'Dispatcher did not become healthy within 180 seconds' >&2
  return 1
}
started=false
recover() {
  local result=$?
  if ((result != 0)) && $started; then
    docker service ps --no-trunc "$service" >&2 || true
    if $existing; then
      echo 'Restoring the previous dispatcher image and configuration.' >&2
      # Reuse the saved template and literal runtime values, pinning the exact
      # previous service image rather than resolving a mutable registry tag.
      load_runtime .deployment/previous.env
      export DISPATCHER_IMAGE="$previous_image"
      if docker stack deploy --with-registry-auth --resolve-image never --compose-file .deployment/previous-stack.yml "$stack" && wait_ready; then
        cp .deployment/previous.env .deployment/runtime.env
        echo 'Previous dispatcher deployment restored.' >&2
      else
        echo 'Automatic rollback failed; inspect the dispatcher service.' >&2
      fi
    else
      docker service rm "$service" >&2 || true
      # Allow Docker to release the candidate reservation before restoring Cloud.
      deadline=$((SECONDS + 60))
      while docker service inspect "$service" >/dev/null 2>&1 && ((SECONDS < deadline)); do sleep 2; done
    fi
    bash ci_cd/prepare-ws-port.sh --restore "$service" >&2 || true
  fi
  exit "$result"
}
trap recover EXIT
started=true
bash ci_cd/prepare-ws-port.sh --release "$service"
if [[ "$mode" == clean ]] && $existing; then
  docker service rm "$service"
  deadline=$((SECONDS + 60))
  while docker service inspect "$service" >/dev/null 2>&1; do
    ((SECONDS < deadline)) || { echo 'Timed out removing dispatcher service' >&2; exit 1; }
    sleep 2
  done
fi
docker stack deploy --with-registry-auth --resolve-image always --compose-file ci_cd/docker-compose.swarm.yml "$stack"
wait_ready
if $force; then
  docker service update --with-registry-auth --detach=true --force "$service" >/dev/null
  wait_ready
fi
# Keep the unrendered template: the server's Docker CLI need only support
# stack deploy, not stack config. Runtime settings are stored separately.
cp ci_cd/docker-compose.swarm.yml .deployment/active-stack.yml.tmp
chmod 600 .deployment/active-stack.yml.tmp
mv .deployment/active-stack.yml.tmp .deployment/active-stack.yml
cp .deployment/candidate.env .deployment/runtime.env
chmod 600 .deployment/runtime.env
rm -f .deployment/candidate.env
# Cutover succeeded; do not restore the old port on subsequent updates.
rm -f .deployment/legacy-ws-service
started=false
docker stack services "$stack"
echo "Dispatcher ready: $client $environment version $version (Docker Swarm)"
