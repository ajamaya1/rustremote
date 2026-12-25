#!/bin/sh
# Runs the Rust library's own tests in a booted iPad simulator.
#   test-core.sh <device id> [test names and options]
set -eu
device=$1; shift
repo=$(cd "$(dirname "$0")/.." && pwd)
out=${CARGO_TARGET_DIR:-$repo/target}
target=aarch64-apple-ios-sim
export CARGO_TARGET_DIR="$out" IPHONEOS_DEPLOYMENT_TARGET=17.5
work=$out/$target/test-core; mkdir -p "$work"
# In the app Xcode adds this Swift file. Here the linker gets it.
xcrun --sdk iphonesimulator swiftc -O -parse-as-library -emit-library -static -module-name enclave \
    -target arm64-apple-ios17.5-simulator "$repo/src/enclave.swift" -o "$work/librrenclave.a"
swift=$(dirname "$(xcrun --find swiftc)")/../lib/swift/iphonesimulator
sdk=$(xcrun --sdk iphonesimulator --show-sdk-path)
printf '#!/bin/sh\nexec cc "$@" "%s" -L"%s" -L"%s/usr/lib/swift"\n' "$work/librrenclave.a" "$swift" "$sdk" > "$work/link.sh"
chmod +x "$work/link.sh"
export CARGO_TARGET_AARCH64_APPLE_IOS_SIM_LINKER="$work/link.sh"
export CARGO_TARGET_AARCH64_APPLE_IOS_SIM_RUNNER="xcrun simctl spawn $device"
cargo test --manifest-path "$repo/Cargo.toml" --release --locked --lib --target "$target" -- "$@"
