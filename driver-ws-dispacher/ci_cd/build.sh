#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
version=${1:?Usage: build.sh IMAGE_TAG [--no-push]}
shift
[[ "$version" =~ ^[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}$ ]] || { echo 'Invalid image tag' >&2; exit 1; }
push=true
if (($#)); then
  [[ $# == 1 && "$1" == --no-push ]] || { echo 'Unknown build option' >&2; exit 1; }
  push=false
fi
python3 -m unittest discover -s ci_cd -p 'test_*.py'
if command -v groovy >/dev/null 2>&1; then groovy ci_cd/test_jenkins.groovy ci_cd/Jenkinsfile; fi
for file in build-run/*.sh ci_cd/*.sh; do bash -n "$file"; done
docker build --platform linux/amd64 --progress plain -f ci_cd/Dockerfile \
  --build-arg "CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-2}" \
  -t "reaxiumapps/driver-ws-dispacher:$version" .
if $push; then docker push "reaxiumapps/driver-ws-dispacher:$version"; fi
