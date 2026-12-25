# Releasing

The rules for when a release may happen are in [CHANGE-CONTROL.md](CHANGE-CONTROL.md); what changed is in the [change records](change-records.md) and [CHANGELOG.md](../CHANGELOG.md). This page is how.

## Before

1. All wanted changes are in `next`, with change records.
2. `version` in `Cargo.toml` is raised (the script refuses a version already on GitHub). For the iPad app, also `ios/Config.xcconfig`.
3. `CHANGELOG.md`: fold in every `changes/*.md` (see its top), rename "Unreleased" to the version, delete the fragments. Commit.
4. Hand tests are ticked off, or written down as open.
5. The owner approves the pull request from `next` into `main`. Merge it, then update your local `main`. The script releases only from `main`.

## Build and test, then post

In Git Bash on the Windows PC:

```sh
MAC=<user>@<mac> sh deploy/release.sh                              # build and test only
MAC=<user>@<mac> KEY_FILE=<signing key.pem> sh deploy/release.sh --post
```

Optional: `MAC_KEY` (SSH key), `MAC_NAME` (name in `known_hosts`), `TARGET_DIR` (Windows build folder), `GH` (GitHub CLI). The Mac must already be in `known_hosts`. The Mac download is Apple silicon only, so the Mac must be one.

## What `deploy/release.sh` does

1. Refuses uncommitted changes and a version that isn't plain numbers. With `--post` it also needs the key file, branch `main` containing GitHub's `main`, and no release with this version yet.
2. **Mac:** replaces `~/rustremote-release/src` with exactly this commit, runs clippy (warnings are errors) and `release-mac.sh` (tests, build, vulnerability check, parts list, ad hoc signature, zip), copies the zip back and compares its hash.
3. **Windows:** clippy, then `release.ps1` (tests, build, vulnerability check, parts list, MSI, hashes).
4. If `cargo-deny` is installed: licences, sources and bans for all of `Cargo.lock`. If not, it prints a note and goes on.
5. Stops if the code changed during the build.
6. Writes one `SHA256SUMS.txt` over the MSI, the Mac zip and both parts lists.
7. Without `--post`: copies everything to `dist/` and ends.
8. With `--post`: signs the hash list (`deploy/sign-sums.sh`), pushes the commit to `main`, creates a **draft** release `v<version>` with all files, then publishes it as latest. GitHub creates the tag.

A failure before step 8 posts nothing. If step 8 stops after creating the draft, delete the draft before running again.

The release notes are a fixed line in the script. To list open hand tests, edit the notes on GitHub afterwards (`gh release edit v<version> --notes-file <file>`).

## What is signed, and how the updater checks it

| Item | Signature |
|---|---|
| `SHA256SUMS.txt` | Ed25519, with the release key (`SHA256SUMS.txt.sig`) |
| Windows programs and MSI | None from this script (`release.ps1 -SignThumbprint` can add one) |
| `LabCommander.app` | Ad hoc only |

`sign-sums.sh` refuses a key that doesn't match the public key in `src/bin/rustremote/update.rs`.

The app's "Check for updates":

1. reads the latest GitHub release and offers it only if it is newer, not a draft or prerelease;
2. needs the exact file name for this computer (`LabCommander-<version>-x64.msi` or `-mac-arm64.zip`; up to 0.6.9 `RustRemote-…`, so every download is posted under both names, and the old Mac zip holds a `RustRemote.app`), so an old signed file can't pose as new;
3. downloads with the system's `curl`, over HTTPS, only from GitHub's hosts, checking every redirect, with size limits;
4. checks the signature on the hash list, then the file's hash;
5. checks the hash again just before installing (Windows holds the file open; the Mac also runs `codesign --verify` and then swaps the app).

The vault and settings are never touched. Keep an offline backup of the private key. If it is lost or stolen, see [Updates](../wiki/Updates.md#the-signing-key).

A bad release is withdrawn by releasing the old code under a higher version; the updater never goes down.

## TestFlight (iPad)

No script does this. In general:

1. An Apple Developer Program account, an app record in App Store Connect with your bundle identifier, and `ios/Local.xcconfig` with your team.
2. Raise `CURRENT_PROJECT_VERSION` (and `MARKETING_VERSION` to match the release) in `ios/Config.xcconfig`, or pass them to `xcodebuild`.
3. In Xcode choose "Any iOS Device", then Product → Archive.
4. In Window → Organizer: Distribute App → TestFlight.
5. In App Store Connect, answer the encryption (export compliance) question, check the privacy details against `ios/RustRemote/PrivacyInfo.xcprivacy`, and add testers.

Never commit team or account details.
