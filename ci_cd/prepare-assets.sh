#!/usr/bin/env bash
# Source this script so Compose sees the exported paths in the deployment shell.
# Running it directly also prepares directories for another API node.

asset_run() {
  if "$@" 2>/dev/null; then return 0; fi
  if [[ $EUID -ne 0 ]] && command -v sudo >/dev/null 2>&1; then
    sudo -n "$@"
  else
    echo "Cannot prepare asset storage: run with directory-owner permissions or passwordless sudo." >&2
    return 1
  fi
}

prepare_asset_directories() {
  export USER_PICTURE_HOST_PATH="${USER_PICTURE_HOST_PATH:-/var/www/html/assets/reaxium_user_images}"
  export REFERRAL_PHOTO_HOST_PATH="${REFERRAL_PHOTO_HOST_PATH:-/var/www/html/assets/referral_photos}"
  export INSPECTION_PHOTO_HOST_PATH="${INSPECTION_PHOTO_HOST_PATH:-/var/www/html/assets/inspection_photos}"
  local asset_uid="${ASSET_CONTAINER_UID:-65532}"
  [[ "$asset_uid" =~ ^[0-9]+$ ]] || { echo 'ASSET_CONTAINER_UID must be numeric.' >&2; return 1; }
  local directory
  # Validate every path before creating or changing any directory.
  for directory in "$USER_PICTURE_HOST_PATH" "$REFERRAL_PHOTO_HOST_PATH" "$INSPECTION_PHOTO_HOST_PATH"; do
    [[ "$directory" == /* && "$directory" != / ]] || {
      echo "Asset host paths must be absolute directories other than /: $directory" >&2
      return 1
    }
  done
  command -v setfacl >/dev/null 2>&1 || {
    echo 'Asset preparation requires setfacl. Install it on the deployment host: sudo apt-get install acl' >&2
    return 1
  }
  for directory in "$USER_PICTURE_HOST_PATH" "$REFERRAL_PHOTO_HOST_PATH" "$INSPECTION_PHOTO_HOST_PATH"; do
    asset_run mkdir -p -- "$directory" || return 1
    # Existing files may belong to Cloud's web user. ACLs retain that ownership
    # while allowing Driver API to overwrite existing photos and create new ones.
    asset_run setfacl -R -m "u:${asset_uid}:rwX" -- "$directory" || return 1
    asset_run setfacl -m "d:u:${asset_uid}:rwx" -- "$directory" || return 1
    echo "Asset directory ready: $directory (API UID $asset_uid)"
  done
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  set -euo pipefail
  prepare_asset_directories
fi
