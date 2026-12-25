# RustRemote is now LabCommander

Same app, new name. Your sessions, passwords and settings stay as they are. There is nothing to set up again.

## How to get it

In RustRemote, click **Check for updates**, as always.

**RustRemote 0.6.8 on Windows** finds the new version but then says "unexpected characters in a file path". That version can't install any update by itself. Download the file that starts with **LabCommander** and ends in **`-x64.msi`** from [Releases](https://github.com/ajamaya1/rustremote/releases/latest) and open it. Updates work by themselves after that.

Downloading it yourself? Take the file that starts with **LabCommander**. The files that start with **RustRemote** are the same app: older versions look for that name when they update.

## What still says RustRemote

These keep the old name on purpose, so that nothing gets lost:

- **Your data folder**, and saved entries in Windows Credential Manager or the Mac's keychain.
- **Windows:** the folder `C:\Program Files\RustRemote` and the program `rustremote.exe` in it.
- **Mac:** if you update, the app's folder stays `RustRemote.app`, but the Mac shows it as LabCommander. A new download is `LabCommander.app`.
- **Company rules:** the policy files and the registry key.
- **A passkey you made earlier** is still listed as RustRemote in Windows. It keeps working. Passkey prompts can also mention `rustremote.local`.

## If something looks old

- **A pin on the Windows taskbar** keeps working, but may still show the old name. Unpin it, and pin LabCommander from the Start menu.
- **A pin in the Start menu** may be gone after the update. Pin LabCommander again.
- **Mac:** did you download it yourself and put it next to the old one? Drag the old RustRemote to the Trash. Both use the same data, so nothing is lost.
- **Mac:** macOS may ask once after an update whether the new version may use the keychain. The entry is called RustRemote. Choose **Always Allow**.
