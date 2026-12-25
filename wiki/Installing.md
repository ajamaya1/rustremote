# Installing

Get the newest version from [Releases](https://github.com/ajamaya1/rustremote/releases/latest). Take a file that starts with **LabCommander**. The ones that start with RustRemote are the same app, for [updating older versions](New-name).

## Windows

Needs 64-bit Windows 10 or later.

1. Download the file ending in **`-x64.msi`**.
2. Open it.
3. If a blue "Windows protected your PC" box appears, click **More info**, then **Run anyway**. The app has no paid certificate, so Windows can't show who made it.
4. When Windows asks for permission, say yes.
5. Open the app from the Start menu.

It installs for everyone on the PC and replaces any older version.

## Mac

Needs macOS 12 or newer, on **Apple silicon** (M1 and later). There is no ready-made download for Intel Macs.

1. Download the file ending in **`-mac-arm64.zip`**. It is sometimes added a little after the Windows one.
2. Double-click the zip.
3. Drag the app (**LabCommander**) into **Applications**.
4. The first time, right-click (or Control-click) the app, choose **Open**, then **Open** again.
5. If macOS still refuses, go to **System Settings → Privacy & Security** and open it there.

When macOS asks whether the app may find devices on your local network, choose **Allow**.

## iPad

The iPad app is still being tested, so there is nothing to download yet. See [iPad app](iPad).

## Uninstall

- **Windows:** Settings → Apps → Installed apps → uninstall it.
- **Mac:** drag the app to the Trash.

Your vault **stays**, so your sessions are there if you install again.

## Where your data lives

| | Folder |
|---|---|
| Windows | `%APPDATA%\RustRemote` |
| Mac | `~/Library/Application Support/RustRemote` |

**`vault.rrv`** is the important file: sessions, logins, passwords and settings, all encrypted. `vault.rrv.bak` is the previous save. [Updates](Updates) never touch it.

Next: [Getting started](Getting-started)
