# Changelog

What changed for people who use LabCommander (called RustRemote up to 0.6.9). The record of every merge, with its commit, how it was tested and how to undo it, is [docs/change-records.md](docs/change-records.md).

**Fragments:** a branch adds 2-6 plain lines in `changes/<branch>.md`. When it is combined, or at the latest at release time, move those lines into "Unreleased" under the right platform, and delete the file.

## Unreleased

### Windows and Mac

- A calmer look on every screen, light and dark.
- A VNC or SSH session can move into its own window and back to a tab without disconnecting (on a Mac, RDP too).
- Live video works on more computers: Apple silicon Macs, and Windows PCs without an NVIDIA card.
- Standard VNC draws pictures faster, and the app redraws only when something changed.
- A new company rule can turn off update checks.
- A Tailscale program that hangs no longer stops the list.
- A VNC login has a time limit, and a jump host must meet the session's safety settings.
- A server can no longer fill memory with an endless terminal window title.
- Settings and edits not yet saved survive the vault locking.
- You are told when a saved password or sign-in couldn't be removed.
- Live video: a decoder that hangs is reported as such.
- Safety: a debugging switch (`SSLKEYLOGFILE`) that could write connection keys to a file is ignored.

### Windows

- Remote Desktop tabs: a **Send keys** menu, correct scaling from the start, keyboard and resize fixes, plainer error messages.
- A busy or minimised session window no longer freezes the others.

### Mac

- A menu bar; closing and quitting work as in other Mac apps; company rules from configuration profiles.
- Remote Desktop: a sharper picture (H.264), a full screen option and resizing.
- Windows 365 opens in a tab.

### iPad

- No iPad release yet. The app is being built on the `ipad` branch; `next` has its touch and keyboard views and the Tailscale list code.

## 0.6.9 (built, not posted yet)

- Mac account logins for VNC now make the Mac prove that it knows your account before it gets your login. Older Macs that can't are refused unless you allow it.
- Live video never falls back to the unencrypted window.
- SSH: "Connected" shows only after the login, proxies never get the saved password, and a setting covers old, weak algorithms.
- Passkeys: no way to lock yourself out by removing them; a lost recovery code can be replaced.
- Safer updates, RDP, Windows 365, Tailscale and vault files, and protection against hostile servers.
- A user guide.
- Releases are built and tested on the owner's computers, no longer on GitHub.

## 0.6.8

- Mac: restarting after an update waits for the old copy to quit. (The release has the Windows download only.)

## 0.6.7

- Edits to sessions are no longer lost; reconnecting uses the current settings.
- Fixes for keyboard focus, tab status and vault lock-outs; only one copy per data folder.
- Protection against hostile servers: limits on screen size, memory and video.
- Releases are signed; a Windows release no longer waits for the Mac build.

## 0.6.6

- **Check for updates** in the app, with signed downloads. (No tag in the repository.)

## 0.6.5

- First version in this repository: tabs for RDP, VNC, SSH and Windows 365, an encrypted vault, Windows and Mac (Windows 365 on Windows only).
