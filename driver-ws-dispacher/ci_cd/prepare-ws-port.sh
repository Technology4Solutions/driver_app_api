#!/usr/bin/env bash
# Release only the known legacy Cloud service's WebSocket mapping, never kill
# arbitrary port owners or remove the Cloud HTTP service.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
action=${1:?Usage: prepare-ws-port.sh --check|--release|--restore EXPECTED_SERVICE}
expected=${2:?Expected dispatcher Swarm service name is required}
[[ "$expected" =~ ^driver-ws-dispacher-[a-z0-9_-]+_dispatcher$ ]] || exit 1
[[ "$action" == --check || "$action" == --release || "$action" == --restore ]] || exit 1
state=.deployment/legacy-ws-service
umask 077
mkdir -p .deployment
if [[ "$action" == --restore ]]; then
  [[ -f "$state" ]] || exit 0
  read -r legacy < "$state"
  [[ "$legacy" =~ ^[A-Za-z0-9_.-]+$ ]] || exit 1
  echo "Restoring legacy WebSocket mapping on $legacy."
  timeout 180s docker service update --update-order stop-first --update-parallelism 1 --detach=false --publish-add published=8585,target=8585,protocol=tcp,mode=host "$legacy"
  rm -f "$state"
  exit 0
fi
# Validate host tooling before any service mutation. Older iproute2 releases
# have no -H option, so strip the header from the portable -ltn output.
command -v ss >/dev/null || { echo 'Install iproute2 (ss) for the host port check.' >&2; exit 1; }
command -v timeout >/dev/null
host_listeners() { ss -ltn 'sport = :8585' | awk 'NR > 1'; }
listeners=$(host_listeners)
legacy= current=false
service_ids=$(docker service ls -q)
for service_id in $service_ids; do
  record=$(docker service inspect --format '{{.Spec.Name}}|{{.Spec.TaskTemplate.ContainerSpec.Image}}|{{range .Spec.EndpointSpec.Ports}}{{if eq .PublishedPort 8585}}{{.TargetPort}}/{{.Protocol}}/{{.PublishMode}}{{end}}{{end}}' "$service_id")
  IFS='|' read -r name image mapping <<< "$record"
  [[ -n "$mapping" ]] || continue
  if [[ "$name" == "$expected" ]]; then
    [[ "$mapping" == 8585/tcp/host ]] || { echo 'Dispatcher has an unexpected port mapping' >&2; exit 1; }
    current=true
  elif [[ "$image" == reaxiumapps/school_bus_backend_image:* || "$image" == reaxiumapps/school_bus_backend_image@* ]]; then
    [[ "$mapping" == 8585/tcp/host && -z "$legacy" ]] || {
      echo 'Ambiguous legacy port ownership; no services were changed.' >&2; exit 1;
    }
    local_tasks=$(docker ps -q --filter "label=com.docker.swarm.service.name=$name")
    [[ -n "$local_tasks" ]] || { echo "Legacy service $name has no task on this host; refusing to change another host's service." >&2; exit 1; }
    legacy=$name
  else
    echo "Port 8585 is reserved by unrelated service $name; no services were changed." >&2
    exit 1
  fi
done
if $current; then
  [[ -z "$legacy" ]] || { echo 'Both legacy and Rust services reserve 8585; resolve ownership first.' >&2; exit 1; }
  echo "Port 8585 belongs to $expected; normal Rust update can proceed."
  exit 0
fi
if [[ -n "$legacy" ]]; then
  echo "Legacy Cloud service $legacy reserves port 8585."
  if [[ "$action" == --release ]]; then
    printf '%s\n' "$legacy" > "$state"
    echo 'Removing only its WebSocket mapping; Cloud task will restart, retaining its other ports.'
    timeout 180s docker service update --update-order stop-first --update-parallelism 1 --detach=false --publish-rm target=8585,protocol=tcp,mode=host "$legacy"
    remaining=$(docker service inspect --format '{{range .Spec.EndpointSpec.Ports}}{{if eq .PublishedPort 8585}}{{.TargetPort}}/{{.Protocol}}/{{.PublishMode}}{{end}}{{end}}' "$legacy")
    if [[ -n "$remaining" ]]; then
      echo "Docker still reserves 8585 in the legacy service specification ($remaining); refusing to deploy Rust." >&2
      exit 1
    fi
    # A converged service update can precede docker-proxy socket cleanup.
    deadline=$((SECONDS + 30))
    while :; do
      listeners=$(host_listeners)
      [[ -n "$listeners" ]] || break
      ((SECONDS < deadline)) || break
      echo 'Waiting for Docker to release host port 8585...'
      sleep 2
    done
  else
    exit 0
  fi
fi
# Docker reservations are checked above; now catch host processes/standalone
# containers. ss is read-only and needs no process-owner privileges here.
listeners=$(host_listeners)
if [[ -n "$listeners" ]]; then
  echo 'Host port 8585 is still occupied by a process or standalone container. No arbitrary process will be killed.' >&2
  echo "$listeners" >&2
  ss -ltnp 'sport = :8585' >&2 || true
  docker ps --format 'table {{.ID}}\t{{.Names}}\t{{.Ports}}' >&2 || true
  exit 1
fi
echo 'Host port 8585 is available for the Rust dispatcher.'
