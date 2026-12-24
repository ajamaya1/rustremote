# Updates

## Update RustRemote

1. Click **Check for updates** at the top.
2. If there is a new one, click **⬇ Get version …**.
3. Click **⟳ Restart to install …**.

Open sessions are closed by the restart. An edit you haven't saved is saved first.

- **Windows:** Windows asks for permission, installs it, and starts the new version.
- **Mac:** RustRemote replaces the app and starts the new one. It must be inside RustRemote.app (keep it in Applications).

Your vault and settings are **not touched**.

## How you're protected

Each release has a list of file fingerprints, **signed** with a private key that only the project owner holds. RustRemote checks the signature and the fingerprint before installing. A changed or fake download is refused.

## For the owner: making a release

1. Raise `version` in `Cargo.toml`.
2. Push to `main`.
3. GitHub builds, tests and posts the release. The **Windows** file is posted first. The **Mac** file is added when its build finishes.

If GitHub's Mac machines were busy, the next push (or **Run workflow** on the Actions page) adds the missing Mac file.

### The signing key

GitHub signs releases with the secret **`RELEASE_SIGNING_KEY`** (an Ed25519 private key in PEM form). Its public half is built into the app. Keep a safe backup of the private key, offline. Never put it in the code.

**If the key is lost**, existing copies can't accept updates signed by a new key. You would need to:

1. Make a new key pair.
2. Put the new public key in `src/bin/rustremote/update.rs` (`RELEASE_KEY`) and in `deploy/sign-sums.sh` (`EXPECTED`).
3. Replace the GitHub secret.
4. Release a new version, and ask everyone to **download and install it by hand** once.

If the key is ever **stolen**, do the same right away.
