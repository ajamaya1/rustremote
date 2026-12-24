#!/bin/sh
# Signs SHA256SUMS.txt in the given folder with the release key (Ed25519).
# The key comes in $KEY (the RELEASE_SIGNING_KEY secret, PEM). A key that
# isn't the one built into the app is refused, so a wrong secret can't post
# an update that every RustRemote would then reject.
# With a second folder, the SHA256SUMS.txt already posted there must carry a
# good signature first, so an altered list is never built on and signed again.
# Usage: KEY=... sh deploy/sign-sums.sh <folder> [<folder with the old list>]
set -eu
EXPECTED=9028a2d05e32157711a545e87bf3efdf0ee0934ff64250f7f42c0eac792c9ccd
old=""
if [ $# -gt 1 ]; then old=$(cd "$2" && pwd); fi
cd "$1"
umask 077
k=$(mktemp)
trap 'rm -f "$k" "$k.pub"' EXIT
printf '%s\n' "$KEY" > "$k"
unset KEY # openssl reads the file: no need to pass the key on to it
got=$(openssl pkey -in "$k" -pubout -outform DER | tail -c 32 | od -An -tx1 | tr -d ' \n')
if [ "$got" != "$EXPECTED" ]; then
    echo "RELEASE_SIGNING_KEY is not the key built into the app (src/bin/rustremote/update.rs)" >&2
    exit 1
fi
openssl pkey -in "$k" -pubout -out "$k.pub"
if [ -n "$old" ]; then
    openssl pkeyutl -verify -pubin -inkey "$k.pub" -rawin -in "$old/SHA256SUMS.txt" -sigfile "$old/SHA256SUMS.txt.sig"
fi
openssl pkeyutl -sign -rawin -inkey "$k" -in SHA256SUMS.txt -out SHA256SUMS.txt.sig
openssl pkeyutl -verify -pubin -inkey "$k.pub" -rawin -in SHA256SUMS.txt -sigfile SHA256SUMS.txt.sig
