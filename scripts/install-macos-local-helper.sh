#!/bin/bash
set -euo pipefail

# Installs only the fixed helper emitted by scripts/build-macos-app.sh. This
# script itself is never run as root; sudo is applied only to fixed /usr/bin tools.
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SOURCE="$ROOT/target/release/bundle/macos/Linekin.app/Contents/Library/LaunchServices/linekin-supplier-helper"
DEST_DIR="/Library/PrivilegedHelperTools"
DEST="$DEST_DIR/app.linekin.desktop.mac-supplier-helper"
MANIFEST_DIR="/Library/Application Support/Linekin"
MANIFEST="$MANIFEST_DIR/mac-supplier-helper.sha256"

if [[ "$(uname -s)" != Darwin ]]; then echo "Install is macOS-only." >&2; exit 2; fi
if [[ ! -f "$SOURCE" || -L "$SOURCE" || ! -x "$SOURCE" ]]; then
  echo "Build the fixed Linekin.app first: $ROOT/scripts/build-macos-app.sh" >&2; exit 2
fi
if [[ -e "$DEST" || -L "$DEST" || -e "$MANIFEST" || -L "$MANIFEST" ]]; then
  echo "A local helper installation already exists. Refusing replacement; review/remove it manually before reinstalling." >&2; exit 2
fi
HASH_LINE="$(/usr/bin/shasum -a 256 "$SOURCE")"
HASH="${HASH_LINE%% *}"
if [[ ! "$HASH" =~ ^[0-9a-f]{64}$ ]]; then echo "Could not calculate helper SHA-256." >&2; exit 2; fi
"$SOURCE" --self-test
printf 'Fixed source: %s\nSHA-256: %s\nDestination: %s\nManifest: %s\n' "$SOURCE" "$HASH" "$DEST" "$MANIFEST"
printf '%s\n' 'This installs one fixed root-owned helper. It does not enable sharing or change network settings.'
if [[ "${1:-}" == "--check" ]]; then exit 0; fi
if [[ "$#" -ne 0 ]]; then echo "Usage: $0 [--check]" >&2; exit 2; fi

# Authenticate the administrator, but never execute this user-writable script as root.
sudo -v
for dir in /Library "/Library/Application Support" "$DEST_DIR" "$MANIFEST_DIR"; do
  if sudo /usr/bin/test -L "$dir"; then echo "Refusing symlinked install directory: $dir" >&2; exit 2; fi
  if ! sudo /usr/bin/test -e "$dir"; then
    sudo /bin/mkdir -m 755 "$dir"
  fi
  if ! sudo /usr/bin/test -d "$dir"; then echo "Expected directory: $dir" >&2; exit 2; fi
  owner="$(sudo /usr/bin/stat -f '%u' "$dir")"
  mode="$(sudo /usr/bin/stat -f '%Lp' "$dir")"
  if [[ "$owner" != 0 ]] || (( (8#$mode & 8#22) != 0 )); then
    echo "Refusing non-root-owned or group/world-writable directory: $dir" >&2; exit 2
  fi
done
# Recheck after obtaining admin credentials. Root-owned destination parents prevent
# unprivileged replacement between this check and install.
if sudo /usr/bin/test -e "$DEST" || sudo /usr/bin/test -L "$DEST" || sudo /usr/bin/test -e "$MANIFEST" || sudo /usr/bin/test -L "$MANIFEST"; then
  echo "Refusing to replace an existing privileged helper or manifest." >&2; exit 2
fi
sudo /usr/bin/install -o root -g wheel -m 755 "$SOURCE" "$DEST"
INSTALLED_HASH_LINE="$(/usr/bin/shasum -a 256 "$DEST")"
INSTALLED_HASH="${INSTALLED_HASH_LINE%% *}"
if [[ "$INSTALLED_HASH" != "$HASH" ]]; then
  echo "Installed helper differs from the reviewed source hash; no manifest written." >&2; exit 2
fi
sudo /usr/bin/install -o root -g wheel -m 444 /dev/null "$MANIFEST"
printf 'linekin-local-helper-v1 %s\n' "$INSTALLED_HASH" | sudo /usr/bin/tee "$MANIFEST" >/dev/null
printf 'Installed fixed helper. Verify without privilege: %s\n' "$DEST"
printf 'SHA-256 manifest: %s\n' "$MANIFEST"
printf '%s\n' 'Starting a sharing session still requires the app administrator authorization request; this installation does not start sharing.'
