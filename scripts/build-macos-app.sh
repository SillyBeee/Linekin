#!/bin/bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TAURI_DIR="$ROOT/apps/desktop/src-tauri"
HELPER_SOURCE="$ROOT/crates/platform-net/src/macos/supplier_helper.rs"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
HELPER_BUILD_DIR="$TARGET_DIR/macos-helper"
HELPER_BUILD="$HELPER_BUILD_DIR/linekin-supplier-helper"
EXPECTED_IDENTIFIER="app.linekin.desktop.mac-supplier-helper"

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "error: macOS bundle helper can only be built on macOS" >&2
  exit 2
fi

RUSTC_BIN="${RUSTC:-$(command -v rustc || true)}"
RUST_ARCH="$(uname -m)"
if [[ "$RUST_ARCH" == "arm64" ]]; then RUST_ARCH="aarch64"; fi
if [[ -z "$RUSTC_BIN" && -x "$ROOT/.toolchain/rustup/toolchains/stable-${RUST_ARCH}-apple-darwin/bin/rustc" ]]; then
  RUSTC_BIN="$ROOT/.toolchain/rustup/toolchains/stable-${RUST_ARCH}-apple-darwin/bin/rustc"
fi
if [[ -z "$RUSTC_BIN" || ! -x "$RUSTC_BIN" ]]; then
  echo "error: rustc not found; set RUSTC or install the macOS Rust toolchain" >&2
  exit 2
fi
export PATH="$(dirname "$RUSTC_BIN"):$ROOT/target/pnpm-bin:$PATH"
if ! command -v pnpm >/dev/null 2>&1; then
  echo "error: pnpm not found; expected bundled project shim in target/pnpm-bin" >&2
  exit 2
fi

mkdir -p "$HELPER_BUILD_DIR"
"$RUSTC_BIN" --edition=2021 -C opt-level=2 --crate-name linekin_supplier_helper "$HELPER_SOURCE" -o "$HELPER_BUILD"
chmod 755 "$HELPER_BUILD"
"$HELPER_BUILD" --self-test

IDENTITY="${LINEKIN_CODESIGN_IDENTITY:-${APPLE_SIGNING_IDENTITY:-}}"
unset APPLE_SIGNING_IDENTITY || true
if [[ -n "$IDENTITY" ]]; then
  IDENTITIES="$(security find-identity -v -p codesigning)"
  if ! grep -Fq "$IDENTITY" <<<"$IDENTITIES"; then
    echo "error: requested codesign identity is not a valid local codesigning identity: $IDENTITY" >&2
    exit 1
  fi
  codesign --force --timestamp --identifier "$EXPECTED_IDENTIFIER" --sign "$IDENTITY" "$HELPER_BUILD"
  codesign --verify --strict "$HELPER_BUILD"
else
  codesign --force --sign - --identifier "$EXPECTED_IDENTIFIER" "$HELPER_BUILD"
fi
HELPER_SHA256="$(/usr/bin/shasum -a 256 "$HELPER_BUILD" | awk '{print $1}')"
if [[ ! "$HELPER_SHA256" =~ ^[0-9a-f]{64}$ ]]; then echo "error: failed to hash final signed helper" >&2; exit 1; fi
export LINEKIN_SUPPLIER_HELPER_SHA256="$HELPER_SHA256"
printf 'Embedded supplier helper SHA-256: %s\n' "$HELPER_SHA256"

TAURI_ARGS=(build --bundles app)
if [[ -n "${LINEKIN_TAURI_CONFIG:-}" ]]; then
  TAURI_ARGS+=(--config "$LINEKIN_TAURI_CONFIG")
fi
if [[ -x "$ROOT/target/tauri-cli/bin/cargo-tauri" ]]; then
  (cd "$TAURI_DIR" && "$ROOT/target/tauri-cli/bin/cargo-tauri" "${TAURI_ARGS[@]}" --config '{"build":{"beforeBuildCommand":""}}')
else
  (cd "$ROOT/apps/desktop" && pnpm exec tauri "${TAURI_ARGS[@]}" --config '{"build":{"beforeBuildCommand":""}}')
fi
APP_BUNDLE="$TARGET_DIR/release/bundle/macos/Linekin.app"
if [[ ! -d "$APP_BUNDLE/Contents" ]]; then
  echo "error: expected Tauri app bundle was not produced: $APP_BUNDLE" >&2
  exit 1
fi

# Seal the app's existing executable/framework code before inserting the helper;
# re-sealing the outer bundle afterward must not rewrite helper bytes.
if [[ -n "$IDENTITY" ]]; then
  codesign --force --deep --timestamp --sign "$IDENTITY" "$APP_BUNDLE"
else
  codesign --force --deep --sign - "$APP_BUNDLE"
fi

LAUNCH_SERVICES="$APP_BUNDLE/Contents/Library/LaunchServices"
install -d -m 755 "$LAUNCH_SERVICES"
install -m 755 "$HELPER_BUILD" "$LAUNCH_SERVICES/linekin-supplier-helper"
BUNDLED_HELPER="$LAUNCH_SERVICES/linekin-supplier-helper"
"$BUNDLED_HELPER" --self-test

if [[ -n "$IDENTITY" ]]; then
  # Seal only the outer app after adding the already-signed helper.
  codesign --force --timestamp --sign "$IDENTITY" "$APP_BUNDLE"
  codesign --verify --deep --strict --verbose=2 "$APP_BUNDLE"
  codesign --verify --strict --verbose=2 "$BUNDLED_HELPER"
else
  echo "warning: no valid signing identity requested; helper is ad-hoc signed only, has no Team ID." >&2
  codesign --force --sign - "$APP_BUNDLE"
  codesign --verify --deep --strict "$APP_BUNDLE"
  SIGNATURE_INFO="$(codesign -dv --verbose=4 "$BUNDLED_HELPER" 2>&1 || true)"
  if ! grep -Fq 'Signature=adhoc' <<<"$SIGNATURE_INFO" || ! grep -Fq 'TeamIdentifier=not set' <<<"$SIGNATURE_INFO"; then
    echo "error: unsigned mode requires an ad-hoc helper with no signing Team ID" >&2
    exit 1
  fi
  "$BUNDLED_HELPER" --self-test
fi

if [[ ! -x "$BUNDLED_HELPER" ]]; then
  echo "error: bundled helper is not executable" >&2
  exit 1
fi
if [[ "$(/usr/bin/shasum -a 256 "$BUNDLED_HELPER" | awk '{print $1}')" != "$HELPER_SHA256" ]]; then
  echo "error: bundled helper bytes differ from the digest compiled into Linekin" >&2
  exit 1
fi
MODE="$(stat -f '%Lp' "$BUNDLED_HELPER")"
if [[ "$MODE" != "755" ]]; then
  echo "error: expected helper mode 755, got $MODE" >&2
  exit 1
fi
printf 'macOS app bundle: %s\nhelper: %s\nmode: %s\n' "$APP_BUNDLE" "$BUNDLED_HELPER" "$MODE"
