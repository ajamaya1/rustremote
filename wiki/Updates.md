# Updates

## Update LabCommander

Get the new version from inside the app.

1. Click **Check for updates** at the top.
2. If there is a new one, click **Get version …**.
3. Click **Restart to install …**.

Open sessions are closed by the restart. An edit you haven't saved is saved first.

- **Windows:** Windows asks for permission, installs it, and starts the new version.
- **Mac:** LabCommander replaces the app and starts the new one. It must be inside RustRemote.app (keep it in Applications).

Your vault and settings are **not touched**.

## If it doesn't work

- **Update failed: try again:** see [Troubleshooting](Troubleshooting#update-failed-try-again).
- **Windows, "Close the separate VNC windows first":** close them, then install.

No button? Your organization may have [turned update checks off](Group-policy).

## How you're protected

Each release has a list of file fingerprints, **signed** with a private key that only the project owner holds. LabCommander checks the signature and the fingerprint before installing. A changed or fake download is refused.

## For the owner: making a release

1. Raise `version` in `Cargo.toml`.
2. On the Windows PC, run `deploy/release.sh --post` in Git Bash (its first lines explain the settings).

It builds and tests on that PC and on a Mac, then posts both files together. If anything fails on either one, nothing is posted. GitHub only keeps the code and the downloads; it builds nothing.

### The signing key

Releases are signed on the owner's PC with an Ed25519 private key (a PEM file). Its public half is built into the app. Keep a safe backup of the private key, offline. Never put it in the code.

**If the key is lost**, existing copies can't accept updates signed by a new key. You would need to:

1. Make a new key pair.
2. Put the new public key in `src/bin/rustremote/update.rs` (`RELEASE_KEY`) and in `deploy/sign-sums.sh` (`EXPECTED`).
3. Release a new version, and ask everyone to **download and install it by hand** once.

If the key is ever **stolen**, do the same right away.
