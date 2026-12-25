# Troubleshooting

## Typing goes nowhere after using an RDP session

This was a problem in old versions, fixed in **0.6.5**. [Update](Updates). If it happens on a newer version, click inside the window where you want to type, and report it.

## "RustRemote is already running"

Only one copy can use your data at a time. Switch to the open window. If you can't find it, end RustRemote in Task Manager (Mac: Activity Monitor or Force Quit) and start it again.

## "Update failed: try again"

Hold the mouse over the button to see why.

| Message contains | What to do |
|---|---|
| couldn't reach GitHub | Check your internet or company firewall |
| has no download for this computer yet | The Mac file may still be building. Try later |
| signature is not valid / doesn't match the signed hash / was changed after it was checked | It was **not** installed. Try again; if it repeats, report it |
| isn't signed / no SHA256SUMS.txt | The release is incomplete. Try later |
| this copy isn't inside RustRemote.app | Mac: move the app to Applications and use that copy |
| can't write next to the app / couldn't move the old version aside | Mac: make sure you can change the Applications folder, or [install by hand](Installing) |

## Live video won't start

Check the list in [Connecting to a Mac](Connecting-to-a-Mac). The usual causes: no suitable NVIDIA card and no "HEVC Video Extensions" from the Microsoft Store (Windows), no Mac account name, a Mac with two screens, or blocked UDP ports 5900/5901. "UDP port 5901 is in use" means that another live session uses it, or that someone is viewing your own Mac's screen right now. Turn off **Live video** to use standard mode.

## A Mac is refused that worked before 0.6.9

See "This computer can't prove it is your Mac" in [Connecting to a Mac](Connecting-to-a-Mac).

## Can't log in with RDP

Try `.\user` for a local account, or your full email for a Microsoft account. Right-click the tab → **Reconnect as…**, and check **Show log** for the error code.

## Can't connect at all

- Is the other computer on and awake?
- Is Remote Desktop, Screen Sharing or SSH turned on there?
- Are you on the same network, or using [Tailscale](Tailscale) or a VPN?
- **Mac:** System Settings → Privacy & Security → Local Network: is RustRemote allowed?

## VNC to an internet address is refused

That's on purpose, because standard VNC isn't encrypted. Use a VPN or SSH tunnel.

## Forgot your password

Try Windows Hello or Touch ID if you added it, or your recovery code. Without any way in, the vault can't be opened.

## Still stuck?

Right-click the tab → **Show log**, then [report it](https://github.com/ajamaya1/rustremote/issues). Don't include passwords.
