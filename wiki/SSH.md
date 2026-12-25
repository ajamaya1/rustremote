# SSH (terminal)

A text window for Linux servers, routers and similar.

It uses the SSH program on your computer. **Windows:** if it's missing, add **OpenSSH Client** under Settings → System → Optional features. **Mac:** nothing to add.

## Connect

1. **New session** → **SSH**.
2. Type the host and user name.
3. Add a password or a **Key file**, or neither (type it in the terminal).
4. Click **Connect**.
5. The first time, check it's the right server, type `yes` and press Enter.

## Copy and paste

| | Windows | Mac |
|---|---|---|
| Copy | Select text, or Ctrl+Shift+C | Select text, or Cmd+C |
| Paste | Right-click, or Ctrl+Shift+V | Right-click, or Cmd+V |
| Stop a program | Ctrl+C | Ctrl+C |

Scroll with the mouse wheel, or Shift+Page Up / Page Down.

## Options

- **Key file**
- **Jump host**: go through another server first. Your saved password isn't used then: type each password in the terminal. The jump host must pass the same safety settings as the server.
- **Port forwards, one per line**, such as `L 8080:localhost:80`
- **tmux session**: your shell survives a dropped connection
- **Remote command**: runs instead of a shell
- **Extra ssh arguments**
- **Keepalives**
- **Reconnect automatically**
- **Compress traffic**
- **Forward ssh-agent (-A)**: only to servers you fully trust
- **Allow old, weak algorithms (SHA-1)**: only for old routers and switches

## If it doesn't work

- **Password refused:** click **Reconnect** and type it again.
- **"no matching key exchange method":** old gear. Turn on **Allow old, weak algorithms (SHA-1)**.
- **This computer's key has changed:** the app stops before your password is sent. It may have been reinstalled, or someone may answer in its place. Ask whoever runs it first. Then click **Reconnect** → **Forget the old key and connect**. If a jump host's key changed, this forgets that one too.
- **The first try fails:** it only reconnects by itself after a working connection drops.
