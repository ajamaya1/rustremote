#!/bin/sh
# Makes a release on your own computers: builds and tests this commit on this
# Windows PC and on a Mac, and posts both downloads to GitHub together. If
# anything fails on either one, nothing is posted. GitHub builds nothing.
#
# Run it in Git Bash, from a commit with a new version in Cargo.toml:
#   MAC=user@host sh deploy/release.sh                      build and test only
#   MAC=user@host KEY_FILE=key.pem sh deploy/release.sh --post    and post it
#
# MAC_KEY     SSH key for the Mac (default: ssh's own choice)
# MAC_NAME    the name the Mac is saved under in known_hosts, if not its address
# KEY_FILE    the release signing key. Keep it out of this folder.
# TARGET_DIR  build folder on this PC (default: C:/build/rustremote)
# Needs: Rust on both, Xcode's command line tools on the Mac, PowerShell 7
# and the GitHub CLI (gh, signed in) here.
set -eu
cd "$(dirname "$0")/.."
post=0
case "${1:-}" in --post) post=1 ;; '') ;; *) echo "unknown option $1" >&2; exit 1 ;; esac
: "${MAC:?set MAC=user@host}"
REPO=ajamaya1/rustremote
# Every download is posted under both names: people and new versions use the
# first; versions up to 0.6.9 only find an update under the app's old name.
# Leaving out the second cuts those off from updates.
names="LabCommander RustRemote"
GH=${GH:-gh}
CARGO=$(command -v cargo || echo "$(cygpath "$USERPROFILE")/.cargo/bin/cargo.exe")
stop() { echo "STOPPED, nothing was posted: $1" >&2; exit 1; }
mac() {
    ssh -o BatchMode=yes -o StrictHostKeyChecking=yes -o ConnectTimeout=10 -o ServerAliveInterval=15 \
        ${MAC_KEY:+-o IdentitiesOnly=yes -i "$MAC_KEY"} ${MAC_NAME:+-o "HostKeyAlias=$MAC_NAME"} "$MAC" "$@"
}

[ -z "$(git status --porcelain)" ] || stop "there are changes that aren't committed"
commit=$(git rev-parse HEAD)
V=$(sed -n 's/^version = "\([0-9.]*\)".*/\1/p' Cargo.toml | head -1)
[ -n "$V" ] || stop "Cargo.toml has no plain version number"
if [ $post = 1 ]; then
    [ -f "${KEY_FILE:-}" ] || stop "set KEY_FILE to the release signing key"
    [ "$(git branch --show-current)" = main ] || stop "not on main"
    git fetch -q origin main
    git merge-base --is-ancestor origin/main HEAD || stop "GitHub has newer code: merge it first"
    # Only a clear "not found" counts, not a failed connection.
    if said=$("$GH" release view "v$V" -R "$REPO" 2>&1); then stop "v$V is already on GitHub: raise the version"; fi
    case "$said" in *"release not found"*) ;; *) stop "can't ask GitHub: $said" ;; esac
fi
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT

echo "== Mac: checks, tests and build of $V"
mac 'rm -rf rustremote-release/src && mkdir -p rustremote-release/src' || stop "can't reach the Mac"
git -c core.autocrlf=false archive "$commit" | mac 'tar -xmf - -C rustremote-release/src' || stop "can't copy the code to the Mac"
mac 'cd rustremote-release/src && export PATH="$HOME/.cargo/bin:$PATH" CARGO_TARGET_DIR="$HOME/rustremote-release/target" &&
    export CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS="--remap-path-prefix=$HOME=~" &&
    cargo clippy --locked --all-targets --color never -- -D warnings && sh release-mac.sh &&
    rm -rf dist/look && ditto -x -k "dist/LabCommander-'"$V"'-mac-arm64.zip" dist/look &&
    if grep -raqF "$HOME" dist/look; then echo "the app contains the path of your home folder" >&2; exit 1; fi' || stop "the Mac version failed"
for f in $names; do
    mac "cat rustremote-release/src/dist/$f-$V-mac-arm64.zip" > "$out/$f-$V-mac-arm64.zip"
    want=$(mac "shasum -a 256 rustremote-release/src/dist/$f-$V-mac-arm64.zip" | cut -c1-64)
    [ "$want" = "$(sha256sum "$out/$f-$V-mac-arm64.zip" | cut -c1-64)" ] || stop "the Mac file didn't arrive whole"
done

echo "== Windows: checks, tests and build of $V"
export CARGO_TARGET_DIR="${TARGET_DIR:-C:/build/rustremote}"
# Keeps your account's name out of the app: Rust writes the paths of source
# files into it. Not RUSTFLAGS, which would switch off .cargo/config.toml.
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="--remap-path-prefix=$USERPROFILE=~"
"$CARGO" clippy --locked --all-targets --color never -- -D warnings || stop "the Windows version failed"
pwsh -NoProfile -File release.ps1 -TargetDir "$CARGO_TARGET_DIR" || stop "the Windows version failed"
for f in rustremote rustvnc; do
    exe="$CARGO_TARGET_DIR/release/$f.exe"
    [ -f "$exe" ] || stop "$f.exe isn't where it was expected"
    if grep -aqiF -e "$USERPROFILE" -e "$(cygpath -m "$USERPROFILE")" "$exe"; then stop "$f.exe contains the path of your home folder"; fi
done
for f in $names; do cp "$f-$V-x64.msi" "$out/"; done
# The lists of packages inside each version, with their licences.
cp sbom.cdx.json "$out/sbom-windows.cdx.json"
mac 'cat rustremote-release/src/dist/sbom-mac.cdx.json' > "$out/sbom-mac.cdx.json" || stop "the Mac's package list didn't arrive"

# The whole of Cargo.lock, licenses and sources, if the tool is there. (Known
# holes in what ships were already checked by both builds above.)
if "$CARGO" deny --version >/dev/null 2>&1; then
    "$CARGO" deny --locked check -W unmaintained licenses sources bans || stop "cargo-deny found something"
else
    echo "NOTE: cargo-deny isn't installed, so licenses and sources were not checked"
fi
[ "$(git rev-parse HEAD)" = "$commit" ] && [ -z "$(git status --porcelain)" ] || stop "the code changed during the build"

(cd "$out" && sha256sum LabCommander-* RustRemote-* sbom-* > SHA256SUMS.txt && cat SHA256SUMS.txt)
if [ $post = 0 ]; then
    mkdir -p dist && cp "$out"/* dist/
    echo "Both versions of $V are built and tested, in dist/. Nothing was posted."
    exit 0
fi
sh deploy/sign-sums.sh "$out" || stop "signing failed"
git push origin "$commit:refs/heads/main"
# A draft until every file is up, so nobody is offered half a release.
"$GH" release create "v$V" -R "$REPO" --draft --target "$commit" --title "LabCommander $V" \
    --notes "Windows and Mac. In the app, click Check for updates. New here? Take the file that starts with LabCommander. The ones that start with RustRemote are the same app, for updating from 0.6.9 and older. If RustRemote 0.6.8 on Windows says \"unexpected characters in a file path\", download the LabCommander .msi and open it." "$out"/*
"$GH" release edit "v$V" -R "$REPO" --draft=false --latest
echo "LabCommander $V is posted for Windows and Mac."
