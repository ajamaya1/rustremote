# Building

Everything is built, tested and released on your own computers. There is no CI or build service, on purpose.

```sh
git clone https://github.com/ajamaya1/rustremote
cd rustremote
git switch next    # current work; main is the last release
```

All platforms need Rust from <https://rustup.rs>, stable 1.94 or newer (IronRDP needs it). `Cargo.lock` is committed: build with `--locked` unless you are changing dependencies.

## Windows

Tools:

- Visual Studio Build Tools with the C++ workload and a Windows SDK (linker and resource compiler).
- Git for Windows (Git Bash, `openssl`, `sha256sum`).
- For releases: PowerShell 7, and optionally `cargo-deny`. Posting also needs the GitHub CLI, signed in.

WiX is not needed: `deploy/build-msi.ps1` uses what Windows has built in.

```powershell
cargo build --release --locked
cargo test --release --locked
cargo clippy --locked --all-targets -- -D warnings
.\release.ps1                          # tests, build, vulnerability check, MSI, parts list, hashes
.\release.ps1 -SkipHardwareTests       # PC without a graphics card
.\release.ps1 -SignThumbprint <thumbprint>   # with your own code signing certificate
```

`release.ps1` builds into `C:\build\rustremote` (change with `-TargetDir`) and leaves the MSI, both programs, `sbom.cdx.json` and `SHA256SUMS.txt` in the repository folder. Its check sends public package names and versions to osv.dev. Security build flags are in `.cargo/config.toml`.

## Mac

Tools: Xcode or its command line tools (`xcode-select --install`; `swiftc`, `python3`, `codesign`), and Rust. macOS 12 is the oldest version the app runs on.

```sh
cargo build --release --locked
cargo test --release --locked
cargo clippy --locked --all-targets -- -D warnings
./release-mac.sh                       # tests, build, checks, LabCommander.app and its zips in dist/
```

The app is signed ad hoc. To use a Developer ID, set `SIGN_ID="Developer ID Application: <name>"`; notarising is up to you. The script builds for the Mac it runs on (Apple silicon or Intel).

To copy a commit from a Windows PC to a Mac, send it with git so line endings stay right:

```sh
git -c core.autocrlf=false archive HEAD | ssh <user>@<mac> 'mkdir -p src && tar -xmf - -C src'
```

## iPad app (branch `ipad`)

Needs a Mac with Xcode 16 or newer (Swift 6) and an iPad simulator. The app needs iPadOS 17.5.

```sh
git switch ipad
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
xcodebuild -project ios/RustRemote.xcodeproj -scheme RustRemote \
    -destination 'platform=iOS Simulator,name=<iPad simulator>' build
```

First get Tailscale's library and Go, and say where they are: [BUILDING-TAILSCALE.md](BUILDING-TAILSCALE.md).

Or open `ios/RustRemote.xcodeproj` and press Run. Xcode runs `ios/build-core.sh` first, which builds the Rust library for the device or simulator.

For a real iPad, create `ios/Local.xcconfig` (not in git), with `DEVELOPMENT_TEAM = <your team>`. With your own team, also change the bundle identifier in the project.

Tests:

```sh
(cd ios/SessionView && swift test)     # on the Mac
cargo test --release --locked          # the shared Rust, including SSH and the RDP core
ios/Walkthrough/run.sh <simulator id> <path to RustRemote.app> ios/Walkthrough/<script>.txt <folder for pictures>
```

## Common failures

| What you see | Cause and fix |
|---|---|
| Linking fails in a deep folder on Windows | 260-character path limit. `$env:CARGO_TARGET_DIR = "C:\build\rustremote"` |
| "adding the icon (needs the Windows SDK)" | Install a Windows SDK. |
| "swiftc could not compile ... (is Xcode installed?)" | Install the command line tools, or `xcode-select -s` to your Xcode. |
| Shell scripts fail on the Mac with odd `\r` errors | Windows line endings. Copy with `git archive` as above. |
| Tests fail on a PC without a graphics card or Remote Desktop control | `-SkipHardwareTests`, or set `SKIP_HARDWARE_TESTS=1`. |
| `stays_smooth_on_every_link` or `a_live_session_works_and_survives_a_loss` fails on a busy computer | Timing tests. Run that test alone before suspecting your change. |
| Passkey test on a Mac with a locked screen | It skips itself. |
| "Tailscale's library is missing" or "Go is missing" | See [BUILDING-TAILSCALE.md](BUILDING-TAILSCALE.md). |
| "this builds the iPad app only" | Pick an iPad or iPad simulator as destination. |
| `can't find crate for core` in an Xcode build | Run the `rustup target add` line above. |
| Signing errors on a real iPad | Check `Local.xcconfig` and the bundle identifier. |
