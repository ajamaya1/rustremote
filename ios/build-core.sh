#!/bin/sh
# Builds the Rust core and the Tailscale device for the app. Xcode runs this before it compiles Swift.
# Result: $OBJROOT/core/$PLATFORM_NAME/librustremote.a
set -eu
case "$PLATFORM_NAME" in
    iphoneos) target=aarch64-apple-ios ;;
    iphonesimulator) target=aarch64-apple-ios-sim ;;
    *) echo "error: this builds the iPad app only"; exit 1 ;;
esac
repo=$(cd "$SRCROOT/.." && pwd)
out=${CARGO_TARGET_DIR:-$repo/target}
# A clean environment: Xcode's own settings point build scripts, which run on
# this Mac, at the iPad's SDK.
env -i HOME="$HOME" USER="${USER:-}" TMPDIR="${TMPDIR:-/tmp}" LANG=en_US.UTF-8 \
    PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin" \
    DEVELOPER_DIR="$DEVELOPER_DIR" CARGO_TARGET_DIR="$out" \
    IPHONEOS_DEPLOYMENT_TARGET="$IPHONEOS_DEPLOYMENT_TARGET" \
    RUSTFLAGS="--remap-path-prefix=$HOME=~ --remap-path-prefix=$repo=." \
    cargo rustc --manifest-path "$repo/Cargo.toml" --locked --release --lib --crate-type staticlib --target "$target"
mkdir -p "$OBJROOT/core/$PLATFORM_NAME"
sh "$SRCROOT/Tailscale/build.sh" "$PLATFORM_NAME" "$OBJROOT/core/$PLATFORM_NAME"
# Only when it changed, so that Xcode doesn't link again for nothing.
cmp -s "$out/$target/release/librustremote.a" "$OBJROOT/core/$PLATFORM_NAME/librustremote.a" ||
    cp "$out/$target/release/librustremote.a" "$OBJROOT/core/$PLATFORM_NAME/librustremote.a"
