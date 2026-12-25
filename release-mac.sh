#!/bin/sh
# Builds LabCommander.app on a Mac: tests, build, known-vulnerability check,
# parts list, signature, hashes. Needs Rust and Xcode's command line tools.
# Usage: ./release-mac.sh          (result in dist/)
# The vulnerability check sends only public package names and versions to osv.dev.
#
# Signing: "ad hoc" by default, which is enough for your own Macs. To give the
# app to others, set SIGN_ID="Developer ID Application: ..." and notarize it.
set -eu
cd "$(dirname "$0")"
export MACOSX_DEPLOYMENT_TARGET=12.0
CARGO=$(command -v cargo || echo "$HOME/.cargo/bin/cargo")
ARCH=$(uname -m)
[ "$ARCH" = arm64 ] && TRIPLE=aarch64-apple-darwin || TRIPLE=x86_64-apple-darwin
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
# It goes into file names and Info.plist.
case "$VERSION" in ''|*[!0-9.]*) echo "Cargo.toml's version \"$VERSION\" isn't a plain version number" >&2; exit 1 ;; esac

"$CARGO" test --release --locked
"$CARGO" build --release --locked --bin rustremote

rm -rf dist
mkdir dist
"$CARGO" tree --locked --target "$TRIPLE" -e normal --prefix none --format "{p}|{l}" > dist/tree.txt
python3 - "$VERSION" <<'EOF'
import json, re, subprocess, sys, datetime
parts = {}
for line in open("dist/tree.txt"):
    m = re.match(r"^(\S+) v(\S+)(?: \([^)]*\))*\|([^(]*)", line)
    if m and m[1] != "rustremote":
        parts[(m[1], m[2])] = m[3].strip()
parts = sorted(parts.items())
assert parts, "no packages found in cargo tree's output"
def ask(url, body=None):
    cmd = ["/usr/bin/curl", "-fsS", "--max-time", "60", url]
    if body is not None:
        cmd += ["-H", "Content-Type: application/json", "--data-binary", "@-"]
    return json.loads(subprocess.run(cmd, input=body and json.dumps(body).encode(), stdout=subprocess.PIPE, check=True).stdout)
bad = 0
query = {"queries": [{"package": {"name": n, "ecosystem": "crates.io"}, "version": v} for (n, v), _ in parts]}
results = ask("https://api.osv.dev/v1/querybatch", query)["results"]
assert len(results) == len(parts)
for ((name, version), _), r in zip(parts, results):
    for v in r.get("vulns", []):
        d = ask("https://api.osv.dev/v1/vulns/" + v["id"])
        info = d["affected"][0].get("database_specific", {}).get("informational")
        bad += not info
        print(f"{info or 'VULNERABLE'}: {name} {version}: {v['id']} {d.get('summary', '')}")
print(f"{len(parts)} packages checked, {bad} with known vulnerabilities")
json.dump({
    "bomFormat": "CycloneDX", "specVersion": "1.5", "version": 1,
    "metadata": {"timestamp": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
                 "component": {"type": "application", "name": "rustremote", "version": sys.argv[1]}},
    "components": [{"type": "library", "name": n, "version": v, "purl": f"pkg:cargo/{n}@{v}",
                    "licenses": [{"expression": lic.replace("/", " OR ")}] if lic else []} for (n, v), lic in parts],
}, open("dist/sbom-mac.cdx.json", "w"), indent=2)
if bad:
    sys.exit("Known vulnerabilities found: update the packages above first (cargo update).")
EOF
rm dist/tree.txt

NAME=$(sed -n 's/.*NAME: &str = "\(.*\)";/\1/p' src/name.rs)
APP=dist/$NAME.app
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" dist/icon.iconset
cp "${CARGO_TARGET_DIR:-target}/release/rustremote" "$APP/Contents/MacOS/$NAME"
for s in 16 32 128 256 512; do
    sips -z $s $s assets/icon.png --out dist/icon.iconset/icon_${s}x${s}.png >/dev/null
    sips -z $((s * 2)) $((s * 2)) assets/icon.png --out dist/icon.iconset/icon_${s}x${s}@2x.png >/dev/null
done
iconutil -c icns dist/icon.iconset -o "$APP/Contents/Resources/icon.icns"
rm -r dist/icon.iconset
# The app was called RustRemote up to 0.6.9, and an updated copy stays in its
# RustRemote.app folder, so that the Dock still finds it. The Mac shows the name
# in InfoPlist.strings instead of a folder's own name, if CFBundleDisplayName
# is that folder's name. In LabCommander.app it isn't, and needs no other name.
mkdir "$APP/Contents/Resources/en.lproj"
printf '"CFBundleName" = "%s";\n"CFBundleDisplayName" = "%s";\n' "$NAME" "$NAME" > "$APP/Contents/Resources/en.lproj/InfoPlist.strings"
cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>$NAME</string>
<key>CFBundleDevelopmentRegion</key><string>en</string>
<key>LSHasLocalizedDisplayName</key><true/>
<key>CFBundleDisplayName</key><string>RustRemote</string>
<key>CFBundleIdentifier</key><string>local.rustremote.app</string>
<key>CFBundleExecutable</key><string>$NAME</string>
<key>CFBundleIconFile</key><string>icon</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$VERSION</string>
<key>CFBundleVersion</key><string>$VERSION</string>
<key>LSMinimumSystemVersion</key><string>12.0</string>
<key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSLocalNetworkUsageDescription</key><string>$NAME connects to the computers you add, including those on your own network.</string>
</dict></plist>
EOF
plutil -lint "$APP/Contents/Info.plist"
codesign --force --options runtime --sign "${SIGN_ID:--}" "$APP"
codesign --verify --strict --verbose=1 "$APP"
ditto -c -k --keepParent "$APP" "dist/$NAME-$VERSION-mac-$ARCH.zip"
# The same app for versions up to 0.6.9, which only take a RustRemote.app out of
# a RustRemote-*.zip. (A folder's name isn't part of its signature.)
mkdir dist/old
ditto "$APP" dist/old/RustRemote.app
codesign --verify --strict --verbose=1 dist/old/RustRemote.app
ditto -c -k --keepParent dist/old/RustRemote.app "dist/RustRemote-$VERSION-mac-$ARCH.zip"
rm -r dist/old
(cd dist && shasum -a 256 *.zip *.json > SHA256SUMS-mac.txt && cat SHA256SUMS-mac.txt)
echo "Release ready: dist/"
