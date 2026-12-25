#!/bin/sh
# Builds the app's small Tailscale device. build-core.sh runs this, in Xcode.
#   build.sh <iphoneos or iphonesimulator> <folder for libtailnode.a>
#   build.sh test [go test's options]     runs its tests on this Mac
#   build.sh stand-in <address> [Mac]     a made-up Tailscale, see standin/run
#   build.sh licences                     writes ../RustRemote/TailscaleLicences.txt
# See docs/BUILDING-TAILSCALE.md. Needs, from the environment or from
# ios/Local.xcconfig:
#   LIBTAILSCALE_DIR  a clone of Tailscale's library, with the commit below
#   GO_DIR            the Go toolchain below (the folder that has bin/go)
set -eu
commit=6e39932dde8ba75d13a79281cb0792d78e74e79f
version=go1.27.5
here=$(cd "$(dirname "$0")" && pwd)
stop() { echo "error: $1 See docs/BUILDING-TAILSCALE.md." >&2; exit 1; }

[ -n "${LIBTAILSCALE_DIR:-}" ] || stop "Tailscale's library is missing. Set LIBTAILSCALE_DIR to a clone of https://github.com/tailscale/libtailscale."
[ -n "${GO_DIR:-}" ] || stop "Go is missing. Set GO_DIR to the folder of $version."
git -C "$LIBTAILSCALE_DIR" cat-file -e "$commit^{commit}" 2>/dev/null || stop "The clone in LIBTAILSCALE_DIR doesn't have commit $commit."
go=$GO_DIR/bin/go
has=$(GOTOOLCHAIN=local "$go" env GOVERSION 2>/dev/null) || stop "GO_DIR has no bin/go that runs."
[ "$has" = "$version" ] || stop "GO_DIR has $has, but this needs $version."

# Everything the app doesn't use stays out: a smaller app with less in it. Above
# all "logtail", Tailscale's upload of activity logs, and all that serves others.
tags=
for part in ace acme advertiseexitnode advertiseroutes androidbin androiddns appconnectors aws bird c2n cachenetmap \
    captiveportal capture cliconndiag clientupdate cloud colorable completion completion_scripts conn25 connreject dbus \
    debugeventbus debugportmapper desktop_sessions dnsresolvecache doctor drive exitnodehealth favorites flashappliance \
    hujsonconf identityfederation iptables kube linkspeed linuxdnsfight listenrawdisco logtail netlog networkmanager \
    oauthkey osrouter outboundproxy peerapiserver portlist posture qrcodes relayserver remoteconfig resolved routecheck \
    runtimemetrics sdnotify serve serviceclientprefs ssh synology syslog syspolicy systray taildrop tap tpm tundevstats \
    useexitnode useroutes wakeonlan webbrowser webclient; do
    tags=$tags,ts_omit_$part
done
tags=${tags#,}

# Taken from the commit itself, so changed files in the clone don't matter. Its
# go.sum names the exact contents of every other module.
fetch() {
    rm -rf "$1"; mkdir -p "$1"
    git -C "$LIBTAILSCALE_DIR" archive "$commit" | tar -xf - -C "$1"
    mkdir "$1/labcommander"
    (cd "$here" && cp -R ./*.go standin "$1/labcommander/")
}
# A clean environment: Xcode's settings would confuse the tools.
clean() {
    env -i HOME="$HOME" TMPDIR="${TMPDIR:-/tmp}" PATH="$GO_DIR/bin:/usr/bin:/bin:/usr/sbin:/sbin" \
        ${DEVELOPER_DIR:+DEVELOPER_DIR="$DEVELOPER_DIR"} ${GOPATH:+GOPATH="$GOPATH"} ${GOMODCACHE:+GOMODCACHE="$GOMODCACHE"} \
        ${GOCACHE:+GOCACHE="$GOCACHE"} GOENV=off GOTOOLCHAIN=local GOFLAGS=-mod=readonly GOTELEMETRY=off CGO_ENABLED=1 "$@"
}

if [ "$1" = test ]; then
    shift
    work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
    fetch "$work/src"; cd "$work/src"
    clean go vet -tags "$tags" ./labcommander/...
    clean go test -tags "$tags" "$@" ./labcommander
    exit
fi

if [ "$1" = stand-in ]; then
    shift
    work=$(mktemp -d)
    fetch "$work/src"; cd "$work/src"
    clean go build -tags "$tags" -o "$work/stand-in" ./labcommander/standin/run
    rm -rf "$work/src"
    exec "$work/stand-in" "$@"
fi

if [ "$1" = licences ]; then
    work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
    fetch "$work/src"; cd "$work/src"
    clean GOOS=ios GOARCH=arm64 go list -deps -tags "ios,$tags" -f '{{with .Module}}{{.Path}} {{.Version}} {{.Dir}}{{end}}' ./labcommander |
        sort -u | grep . > "$work/modules"
    echo "Go $version $GO_DIR" >> "$work/modules"
    {
        echo "The part of this app that connects to Tailscale is made with Tailscale's own"
        echo "library and with the packages below. This app is not made by Tailscale Inc."
        while read -r name rest; do
            folder=${rest##* } number=${rest% *}
            [ "$number" != "$folder" ] || number=$commit # the library itself
            printf '\n\n======== %s %s\n\n' "$name" "$number"
            # Every one has to have its licence.
            cat "$folder/LICENSE"
        done < "$work/modules"
    } > "$here/../RustRemote/TailscaleLicences.txt"
    cut -d' ' -f1,2 "$work/modules"
    exit
fi

sdk=$1 out=$2 work=$2/tailnode
case "$sdk" in
    iphoneos) least=-miphoneos-version-min ;;
    iphonesimulator) least=-mios-simulator-version-min ;;
    *) stop "Unknown platform $sdk." ;;
esac
# Again only when something changed.
now=$( (echo "$commit $version $sdk ${IPHONEOS_DEPLOYMENT_TARGET:-17.5}"; xcrun --sdk "$sdk" --show-sdk-version; cat "$here"/*.go "$here/build.sh") | shasum -a 256)
if [ -f "$out/libtailnode.a" ] && [ "$(cat "$work/made-from" 2>/dev/null)" = "$now" ]; then exit 0; fi
fetch "$work/src"; cd "$work/src"
clean GOOS=ios GOARCH=arm64 \
    CC="$(xcrun --sdk "$sdk" --find clang) -arch arm64 -isysroot $(xcrun --sdk "$sdk" --show-sdk-path) $least=${IPHONEOS_DEPLOYMENT_TARGET:-17.5}" \
    go build -trimpath -ldflags "-s -w -buildid=" -tags "ios,$tags" -buildmode=c-archive -o "$work/libtailnode.a" ./labcommander
mv "$work/libtailnode.a" "$out/libtailnode.a"
echo "$now" > "$work/made-from"
rm -rf "$work/src"
