#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
bump=patch; platform=linux/amd64; push=true; save=true
while (($#)); do
  case "$1" in
    -t) bump=${2:?}; shift 2 ;;
    --platform) platform=${2:?}; shift 2 ;;
    --no-push) push=false; shift ;;
    --dry-run) push=false; save=false; shift ;;
    --versions) cat VERSION; exit 0 ;;
    -h|--help) echo 'build.sh [-t patch|minor|major] [--platform linux/amd64] [--no-push|--dry-run] [--versions]'; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; exit 1 ;;
  esac
done
current=$(tr -d '[:space:]' < VERSION)
[[ "$current" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] || { echo 'Invalid VERSION' >&2; exit 1; }
IFS=. read -r major minor patch <<< "$current"
case "${bump,,}" in
  major) major=$((major+1)); minor=0; patch=0 ;;
  minor) minor=$((minor+1)); patch=0 ;;
  patch) patch=$((patch+1)) ;;
  *) echo 'BUILD_SIZE must be PATCH, MINOR or MAJOR' >&2; exit 1 ;;
esac
version="$major.$minor.$patch"
# Python configuration/deployment checks run inside ci_cd/Dockerfile, not Jenkins.
if command -v groovy >/dev/null 2>&1; then groovy ci_cd/test_jenkins.groovy ci_cd; fi
for file in build-run/*.sh ci_cd/*.sh; do bash -n "$file"; done
docker build --platform "$platform" --progress plain -f ci_cd/Dockerfile \
  --build-arg "CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-2}" \
  -t "reaxiumapps/driver-ws-dispacher:$version" .
if $push; then docker push "reaxiumapps/driver-ws-dispacher:$version"; fi
if $save; then printf '%s\n' "$version" > VERSION; fi
echo "Built dispatcher version $version"
