# Installing

Get the newest version from [Releases](https://github.com/ajamaya1/rustremote/releases/latest).

## Windows

Needs 64-bit Windows 10 or later.

1. Download the file ending in **`-x64.msi`**.
2. Open it.
3. If a blue "Windows protected your PC" box appears, click **More info**, then **Run anyway**. This happens because RustRemote has no paid code-signing certificate, so Windows can't show who made it.
4. When Windows asks for permission (the UAC prompt), say yes.
5. Open **RustRemote** from the Start menu.

It installs for everyone on the PC and replaces any older version.

## Mac

Needs macOS 12 or newer. The download is for **Apple silicon** Macs (M1 and later). There is no ready-made download for Intel Macs.

1. Download the file ending in **`-mac-arm64.zip`**. (The Mac file is sometimes added to a release a little after the Windows one. If it's missing, check again later.)
2. Double-click the zip to unpack it.
3. Drag **RustRemote.app** into your **Applications** folder.
4. The first time, right-click (or Control-click) the app and choose **Open**, then **Open** again.
5. If macOS still refuses (newer versions of macOS do), go to **System Settings → Privacy & Security** and choose to open it anyway.

The extra steps are needed because the app is only signed "ad hoc", not with an Apple developer certificate.

The first time you connect to a computer on your own network, macOS asks whether RustRemote may find devices on your local network. Choose **Allow**.

## iPad

The iPad app is called **LabCommander** and is still being tested, so there is nothing to download yet. It is for iPad only, with iPadOS 17.5 or newer. There is no iPhone app.

## Uninstalling

**Windows:** Settings → Apps → Installed apps → RustRemote → Uninstall.

**Mac:** drag RustRemote from Applications to the Trash.

Uninstalling **keeps your vault**, so your sessions are still there if you install again.

## Where your data lives

| | Folder |
|---|---|
| Windows | `%APPDATA%\RustRemote` (paste this into File Explorer's address bar) |
| Mac | `~/Library/Application Support/RustRemote` |

The important file is **`vault.rrv`**: your sessions, logins, passwords and settings, all encrypted. `vault.rrv.bak` is the previous save.

[Updates](Updates) only replace the program. They **never touch your vault**.

Next: [Getting started](Getting-started)
