#!/bin/sh
# Walks through the app in the simulator and takes pictures.
#   run.sh <device id> <RustRemote.app> <script> <folder for pictures>
# Commands in the script: see walk.m; and here: shot|name, dark, light, home,
# open, finger (a match on a simulated Touch ID).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
device=$1 app=$2 script=$3 pictures=$4
id=com.ajamaya.rustremote
sim() { xcrun simctl "$@" 2>&1 | grep -v "^Install " || true; }
export WALK_DIR=${TMPDIR:-/tmp}/rustremote-walk-$device
rm -rf "$WALK_DIR"; mkdir -p "$WALK_DIR" "$pictures"
cp "$script" "$WALK_DIR/script"; : > "$WALK_DIR/walk.log"
xcrun --sdk iphonesimulator clang -arch arm64 -mios-simulator-version-min=17.5 -fobjc-arc -dynamiclib -w \
    -framework UIKit -framework Foundation -framework CoreGraphics -o "$WALK_DIR/walk.dylib" "$here/walk.m"
sim terminate "$device" $id >/dev/null
[ -n "${KEEP:-}" ] || sim uninstall "$device" $id
sim install "$device" "$app"
SIMCTL_CHILD_WALK_DIR="$WALK_DIR" SIMCTL_CHILD_DYLD_INSERT_LIBRARIES="$WALK_DIR/walk.dylib" sim launch "$device" $id
n=0
while [ $n -lt ${LIMIT:-1800} ]; do
    if [ -f "$WALK_DIR/ask" ]; then
        ask=$(cat "$WALK_DIR/ask")
        case "$ask" in
            shot\|*) sim io "$device" screenshot "$pictures/${ask#shot|}.png" >/dev/null ;;
            dark|light) sim ui "$device" appearance "$ask" ;;
            home) sim launch "$device" com.apple.Preferences >/dev/null ;;
            finger) sim spawn "$device" notifyutil -p com.apple.BiometricKit_Sim.fingerTouch.match ;;
            *) echo "unknown: $ask" ;;
        esac
        rm -f "$WALK_DIR/ask"
    fi
    if grep -qE "^(DONE|FAILED)" "$WALK_DIR/walk.log"; then break; fi
    sleep 0.1; n=$((n + 1))
done
cat "$WALK_DIR/walk.log"
grep -q "^DONE" "$WALK_DIR/walk.log"
