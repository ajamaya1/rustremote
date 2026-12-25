#!/bin/sh
# Walks through the app in the simulator and takes pictures.
#   run.sh <device id> <RustRemote.app> <script> <folder for pictures>
# Commands in the script: see walk.m; and here: shot|name, dark, light, away,
# pick|name (that file, given in $FILE), turn|side or turn|up,
# net|... (needs $TAILSCALE_STAND_IN, the address of ios/Tailscale/standin/run),
# away|name (names the picture of the app switcher), save|name (an export goes
# to that file in the walk's folder), face and wrongface (Face ID),
# finger (a match on the simulated Touch ID), enroll (turn that on).
# Windows 365 sessions show cloud.html, unless NET=1 asks for the real page.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
device=$1 app=$2 script=$3 pictures=$4
id=com.ajamaya.rustremote
sim() { xcrun simctl "$@" 2>&1 | grep -v "^Install " || true; }
export WALK_DIR=${TMPDIR:-/tmp}/rustremote-walk-$device
rm -rf "$WALK_DIR"; mkdir -p "$WALK_DIR" "$pictures"
cp "$script" "$WALK_DIR/script"; cp "$here/cloud.html" "$WALK_DIR/"; [ -z "${FILE:-}" ] || cp "$FILE" "$WALK_DIR/";  : > "$WALK_DIR/walk.log"
xcrun --sdk iphonesimulator clang -arch arm64 -mios-simulator-version-min=17.5 -fobjc-arc -dynamiclib -w \
    -framework UIKit -framework Foundation -framework CoreGraphics -framework WebKit -o "$WALK_DIR/walk.dylib" "$here/walk.m"
sim terminate "$device" $id >/dev/null
[ -n "${KEEP:-}" ] || sim uninstall "$device" $id
sim install "$device" "$app"
# In brackets, so that no other app gets the helper too.
(
    # Without a made-up Tailscale: nowhere, so never the real one.
    export SIMCTL_CHILD_TAILSCALE_STAND_IN="${TAILSCALE_STAND_IN:-http://127.0.0.1:9}"
    [ "${NET:-}" = 1 ] || export SIMCTL_CHILD_WALK_PAGE=cloud.html
    export SIMCTL_CHILD_RR_FIGURES="$pictures/figures.txt" SIMCTL_CHILD_WALK_DIR="$WALK_DIR" SIMCTL_CHILD_DYLD_INSERT_LIBRARIES="$WALK_DIR/walk.dylib"
    sim launch "$device" $id
)
n=0
while [ $n -lt ${LIMIT:-1800} ]; do
    if [ -f "$WALK_DIR/ask" ]; then
        ask=$(cat "$WALK_DIR/ask")
        case "$ask" in
            shot\|*) sim io "$device" screenshot "$pictures/${ask#shot|}.png" >/dev/null ;;
            dark|light) sim ui "$device" appearance "$ask" ;;
            away|away\|*) # to another app and back; and what the app switcher showed meanwhile
                sim launch "$device" com.apple.Preferences >/dev/null; sleep 3
                snap=$(ls -t "$(xcrun simctl get_app_container "$device" $id data 2>/dev/null)"/Library/SplashBoard/Snapshots/*/*.ktx 2>/dev/null | head -1)
                [ -z "$snap" ] || sips -s format png "$snap" --out "$pictures/$(echo "$ask" | sed "s/^away$/app-switcher/; s/^away|//").png" >/dev/null 2>&1 || true
                sim launch "$device" $id >/dev/null ;;
            enroll) sim spawn "$device" notifyutil -s com.apple.BiometricKit.enrollmentChanged 1 >/dev/null
                sim spawn "$device" notifyutil -p com.apple.BiometricKit.enrollmentChanged >/dev/null ;;
            face) sim spawn "$device" notifyutil -p com.apple.BiometricKit_Sim.pearl.match ;;
            wrongface) sim spawn "$device" notifyutil -p com.apple.BiometricKit_Sim.pearl.nomatch ;;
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
