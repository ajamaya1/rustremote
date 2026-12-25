# SSH (terminal)

A text window for Linux servers, routers and similar. RustRemote uses the SSH program already on your computer.

**Windows:** if SSH is missing, add it under Settings → System → Optional features → **OpenSSH Client**. **Mac:** nothing to add.

## Connect

1. **➕ New session** → **SSH (terminal)**.
2. Enter the host and username.
3. Add a password, or a **Key file**, or neither (you can type the password in the terminal).
4. Click **▶ Connect**.

The first time you connect to a server, you're asked "yes/no" about its key. Check it's the right server, then type `yes` and press Enter.

## Copy and paste

| | Windows | Mac |
|---|---|---|
| Copy | Select text with the mouse (or Ctrl+Shift+C) | Select text (or Cmd+C) |
| Paste | Right-click (or Ctrl+Shift+V) | Right-click (or Cmd+V) |
| Stop a running program | Ctrl+C | Ctrl+C |

Scroll back with the mouse wheel, or Shift+Page Up / Page Down.

## Options

- **Key file**
- **Jump host**: go through another server first. Your saved password isn't used then: you type each password in the terminal yourself. The jump host has to meet the same safety settings as the server: no old, weak algorithms unless you tick the box for them
- **Port forwards**: one per line, such as `L 8080:localhost:80`, `R 9000:localhost:9000` or `D 1080`
- **tmux session**: your shell and programs survive a dropped connection (tmux must be on the server)
- **Remote command**: run this instead of a normal shell (not with tmux)
- **Extra ssh args**
- **Keepalives**: notice dead connections quickly
- **Reconnect automatically if the connection drops**
- **Compress traffic**: helps on slow links
- **Forward ssh-agent (-A)**: only to servers you fully trust
- **Allow old, weak algorithms (SHA-1)**: only for old gear that says "no matching key exchange method"

The dot turns green once you're logged in. RustRemote reconnects by itself only if a working connection drops, not if the first try fails.

If the server rejects your saved password, RustRemote stops retrying. Right-click the tab → **Reconnect as…**.

## If the server's key has changed

RustRemote stops and tells you. The server may have been reinstalled, or someone may be in between. Ask whoever runs it before you go on.
