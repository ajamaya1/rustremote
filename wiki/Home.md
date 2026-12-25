# RustRemote

RustRemote keeps all your remote computers in one place, on **Windows** and **Mac**. Pick a computer from the list, double-click it, and it opens in a tab.

It connects to:

- **Windows PCs** with Remote Desktop ([RDP](RDP))
- **Macs** with Screen Sharing ([VNC](Connecting-to-a-Mac))
- **Linux, servers and network gear** with a text terminal ([SSH](SSH))
- **[Windows 365](Windows-365) Cloud PCs**

Your list and passwords are kept in one encrypted file, called [the vault](The-vault).

## Start here

1. [Install it](Installing)
2. [Get started](Getting-started)
3. Stuck? See [Troubleshooting](Troubleshooting)

## What's new

This guide was written for version **0.6.9**.

- **0.6.9**: a big security round. A Mac must now prove it's really yours before it gets your login, SSH errors are in plain words, and you can get a new recovery code with your passkey.
- **0.6.8**: after an update on the Mac, the new version waits for the old one to close before it starts.
- **0.6.7**: a round of bug and security fixes. Unsaved edits are no longer lost, and reconnecting uses your latest settings.
- **0.6.6**: the **Check for updates** button.

Newest download: [Releases](https://github.com/ajamaya1/rustremote/releases/latest)

## Windows and Mac at a glance

Most things work the same. These are the differences today:

| Feature | Windows | Mac |
|---|---|---|
| RDP, VNC, SSH in tabs | Yes | Yes |
| Live video from a Mac | Yes, with a suitable NVIDIA card or the HEVC Video Extensions | Yes, with Apple silicon |
| Windows 365 | Yes | Yes, without passkeys, microphone, camera and file transfer |
| Use all monitors, H.264 graphics, RDP "Full screen" option | Yes | No |
| "Send keys" menu in RDP | Yes | Yes |
| Phone or security key as a passkey | Yes | No |
| Move a tab into its own window | VNC and SSH | RDP, VNC and SSH |
| Open sessions in the windows of other programs | Yes | No |
| Company rules (Group Policy) | Yes | No |
