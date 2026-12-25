#!/usr/bin/env bash
# Builds and packages Horizon (horizon-client) as an iOS Horizon.app bundle and optional .ipa.
#
#   tools/ios/build.sh [sim|device|ipa] [--profile fast|release|dev] [--install] [--out DIR] [--system-allocator]
#
# Modes:
#   ipa     Build for aarch64-apple-ios, assemble Horizon.app, and package Horizon-iOS.ipa (default).
#   device  Build for aarch64-apple-ios and assemble Horizon.app (without packing an .ipa).
#   sim     Build for aarch64-apple-ios-sim and assemble Horizon.app.
#
# Options:
#   --profile fast|release|dev   Cargo profile (default: fast).
#   --install                    In sim mode, install and launch Horizon.app on the booted Simulator.
#   --out DIR                    Output directory (default: $OUT_DIR or target/ios).
#   --system-allocator           Build with the system allocator instead of mimalloc (iOS TLS/Jetsam fallback).
#   -h, --help                   Show this usage message.
#
# Environment:
#   VERSION                      Override CFBundleShortVersionString / CFBundleVersion (default: Cargo.toml).
#   OUT_DIR                      Default output directory when --out is not passed.
#   IPHONEOS_DEPLOYMENT_TARGET   Minimum iOS deployment target for Cargo/cc-rs (default: 15.0, matching Info.plist).
#   IOS_SIGN_IDENTITY            Code-signing identity for device/ipa builds (applies ios/Entitlements.plist).
#                                When unset, Horizon.app is ad-hoc signed for AltStore / SideStore / Sideloadly / TrollStore.
#
# Never bundles Mojang game jars or prepared resources; players copy horizon-client/26.3 into
# Files > On My iPhone > Horizon on the device (see docs/ios.md).
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)

usage() {
  cat <<'EOF'
Usage: tools/ios/build.sh [sim|device|ipa] [--profile fast|release|dev] [--install] [--out DIR] [--system-allocator]

Modes:
  ipa     Build for aarch64-apple-ios and create Horizon.app + Horizon-iOS.ipa (default)
  device  Build for aarch64-apple-ios and create Horizon.app
  sim     Build for aarch64-apple-ios-sim and create Horizon.app

Options:
  --profile fast|release|dev   Cargo build profile (default: fast)
  --install                    Install and launch in the booted iOS Simulator (sim mode only)
  --out DIR                    Output directory (default: $OUT_DIR or target/ios)
  --system-allocator           Use the iOS system allocator instead of mimalloc
  -h, --help                   Show this help text
EOF
}

mode="ipa"
mode_set=0
profile="fast"
install=0
system_allocator=0
out="${OUT_DIR:-$repo/target/ios}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    sim|device|ipa)
      if [[ "$mode_set" -eq 1 ]]; then
        echo "error: build mode specified more than once ('$mode' and '$1')" >&2
        exit 1
      fi
      mode="$1"
      mode_set=1
      shift
      ;;
    --profile)
      if [[ $# -lt 2 ]]; then
        echo "error: --profile requires an argument (fast, release, or dev)" >&2
        exit 1
      fi
      profile="$2"
      shift 2
      ;;
    --profile=*)
      profile="${1#--profile=}"
      shift
      ;;
    --install)
      install=1
      shift
      ;;
    --system-allocator)
      system_allocator=1
      shift
      ;;
    --out)
      if [[ $# -lt 2 ]]; then
        echo "error: --out requires a directory path" >&2
        exit 1
      fi
      out="$2"
      shift 2
      ;;
    --out=*)
      out="${1#--out=}"
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown argument: $1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

case "$mode" in
  sim)
    rust_target="aarch64-apple-ios-sim"
    ;;
  device|ipa)
    rust_target="aarch64-apple-ios"
    ;;
esac

case "$profile" in
  dev)
    profile_args=()
    profile_dir="debug"
    ;;
  fast)
    profile_args=(--profile fast)
    profile_dir="fast"
    ;;
  release)
    profile_args=(--release)
    profile_dir="release"
    ;;
  *)
    echo "error: unknown profile '$profile' (expected fast, release, or dev)" >&2
    exit 1
    ;;
esac

if [[ "$install" -eq 1 && "$mode" != "sim" ]]; then
  echo "error: --install is only supported with 'sim' mode (for devices, sideload Horizon-iOS.ipa or deploy via Xcode)" >&2
  exit 1
fi

plist_template="$repo/ios/Info.plist"
entitlements="$repo/ios/Entitlements.plist"
icon_src="$repo/packaging/icons/hicolor/512x512/apps/horizon.png"

for required in "$plist_template" "$entitlements" "$icon_src"; do
  if [[ ! -f "$required" ]]; then
    echo "error: missing required file: $required" >&2
    exit 1
  fi
done

if [[ -n "${VERSION:-}" ]]; then
  version="$VERSION"
else
  version=$(awk '
    /^\[package\]/ { in_pkg = 1; next }
    /^\[/ { in_pkg = 0 }
    in_pkg && /^[[:space:]]*version[[:space:]]*=/ {
      sub(/^[^"]*"/, "")
      sub(/".*$/, "")
      print
      exit
    }
  ' "$repo/crates/horizon-client/Cargo.toml")
  version="${version:-0.1.0}"
fi

mkdir -p "$out"
out=$(cd "$out" && pwd)

cargo_features="audio,friends"
if [[ "$system_allocator" -eq 1 ]]; then
  cargo_features="${cargo_features},system-allocator"
fi

# Match ios/Info.plist MinimumOSVersion (15.0) so C dependencies (libmimalloc-sys, ring) do not
# stamp LC_BUILD_VERSION minos with the latest Xcode SDK. Keep SDKROOT unset so cc-rs
# auto-detects iphoneos vs iphonesimulator for the chosen Rust target.
export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-15.0}"

if [[ -n "${CARGO_TARGET_DIR:-}" ]]; then
  case "$CARGO_TARGET_DIR" in
    /*) target_dir="$CARGO_TARGET_DIR" ;;
    *)  target_dir="$(pwd)/$CARGO_TARGET_DIR" ;;
  esac
  (
    cd "$repo"
    CARGO_TARGET_DIR="$target_dir" cargo build \
      -p horizon-client \
      --bin horizon-client \
      --target "$rust_target" \
      ${profile_args[@]+"${profile_args[@]}"} \
      --no-default-features \
      --features "$cargo_features"
  )
else
  target_dir="$repo/target"
  (
    cd "$repo"
    cargo build \
      -p horizon-client \
      --bin horizon-client \
      --target "$rust_target" \
      ${profile_args[@]+"${profile_args[@]}"} \
      --no-default-features \
      --features "$cargo_features"
  )
fi

binary="$target_dir/$rust_target/$profile_dir/horizon-client"
if [[ ! -f "$binary" ]]; then
  echo "error: expected built binary not found at $binary" >&2
  exit 1
fi

# Assemble Horizon.app (never bundle Mojang jars, assets, or prepared resources).
app="$out/Horizon.app"
rm -rf "$app"
mkdir -p "$app"

cp "$binary" "$app/horizon-client"
chmod 755 "$app/horizon-client"

sed "s|@VERSION@|$version|g" "$plist_template" > "$app/Info.plist"
if command -v plutil >/dev/null 2>&1; then
  plutil -lint "$app/Info.plist"
fi

printf 'APPL????' > "$app/PkgInfo"

make_icon() {
  local size=$1
  local dest=$2
  if command -v sips >/dev/null 2>&1; then
    sips -s format png -z "$size" "$size" "$icon_src" --out "$dest" >/dev/null
  else
    cp "$icon_src" "$dest"
  fi
}

make_icon 120 "$app/AppIcon60x60@2x.png"
make_icon 180 "$app/AppIcon60x60@3x.png"
make_icon 152 "$app/AppIcon76x76@2x.png"
make_icon 1024 "$app/AppIcon1024.png"

if command -v codesign >/dev/null 2>&1; then
  if [[ "$mode" == "sim" ]]; then
    codesign --force --sign - "$app"
  elif [[ -n "${IOS_SIGN_IDENTITY:-}" ]]; then
    codesign --force --entitlements "$entitlements" --sign "$IOS_SIGN_IDENTITY" "$app"
  else
    codesign --force --sign - "$app"
  fi
else
  echo "warning: codesign not found; leaving $app unsigned" >&2
fi

if [[ "$mode" == "ipa" ]]; then
  ipa="$out/Horizon-iOS.ipa"
  rm -rf "$out/Payload" "$ipa"
  mkdir -p "$out/Payload"
  cp -Rp "$app" "$out/Payload/Horizon.app"
  if command -v ditto >/dev/null 2>&1; then
    # --keepParent keeps Payload/ as the top-level directory required by the .ipa format.
    (cd "$out" && ditto -c -k --norsrc --noextattr --noqtn --keepParent Payload Horizon-iOS.ipa)
  elif command -v zip >/dev/null 2>&1; then
    (cd "$out" && zip -qry Horizon-iOS.ipa Payload)
  else
    rm -rf "$out/Payload"
    echo "error: neither ditto nor zip is available to package $ipa" >&2
    exit 1
  fi
  rm -rf "$out/Payload"
  echo "Built $app and $ipa"
elif [[ "$mode" == "sim" && "$install" -eq 1 ]]; then
  xcrun simctl install booted "$app"
  xcrun simctl launch booted dev.horizon.client
  echo "Installed and launched $app on booted Simulator"
else
  echo "Built $app"
fi
