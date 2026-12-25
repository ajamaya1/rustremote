# Security

How your passwords and connections are protected. Full details, including known gaps, are in [SECURITY.md](https://github.com/ajamaya1/rustremote/blob/main/SECURITY.md).

## What protects you

- Everything saved is in one encrypted file (AES-256, with a slow key from your password).
- The vault locks when you're away.
- Optional two-step protection with a passkey.
- RDP and SSH are encrypted. Standard VNC encrypts only the login; live video encrypts everything.
- A security log records unlocks, setting changes and connections, without passwords, host names or user names. See it under **Settings → Security log**.
- [Your devices](Your-devices) only talk to devices you added yourself, over Tailscale, with their own encryption on top.
- Updates are checked against a signature before installing.
- A jump host must pass the same safety settings as the server.
- If a saved password or sign-in can't be removed, the app tells you.

## Good habits

1. Use a long master password that you use nowhere else.
2. Add a passkey and keep recovery codes on paper.
3. Leave the lock on and "Unlock with Windows / this Mac" off.
4. Use VNC only at home or over a VPN.
5. Turn off clipboard sharing for computers you don't fully trust.

## Being honest

- Nobody independent has audited LabCommander.
- The programs aren't code-signed, so Windows and macOS can't show who made them.
- A harmful program running as you while the vault is open could read it.
